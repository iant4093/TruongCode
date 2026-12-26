//! Project the runtime's *listed* skills into the focused workbench. The
//! comparison revision authorizes nothing; actual reads still require review.
use super::{AppRuntime, Inner, McpAuthState, Runtime, SessionOwner, DEFAULT_AGENT_ID};
use crate::dto::{McpSkillMention, McpSkillMentions};
use opencode_core::AgentMode;
use opencode_integrations::mcp::McpSkillSource;
use std::sync::{atomic::Ordering, Arc, Weak};
use uuid::Uuid;

pub(crate) const CHANGED: &str = "The skill menu changed. Open it again.";
const LIMIT: usize = 512;

#[derive(PartialEq, Eq)]
struct Owner {
    window: u64,
    session: Option<(Uuid, i64)>,
    mode: AgentMode,
    agent: String,
    model: (String, String),
    sources: Vec<(McpSkillSource, u64)>,
}

pub(super) struct Review {
    runtime: Weak<Runtime>,
    owner: Owner,
    items: Vec<McpSkillMention>,
    revision: Uuid,
}

impl Owner {
    fn capture(app: &AppRuntime, state: &Inner, runtime: &Runtime) -> Option<Self> {
        if state.pending_new_session
            || state.pending_new_goal.is_some()
            || state.session.as_ref().is_some_and(|row| {
                row.parent_id.is_some() || row.workspace_path != runtime.workspace_key
            })
            || state
                .mcp_auth_overrides
                .values()
                .any(|status| status.state == McpAuthState::Pending)
        {
            return None;
        }
        let sources: Vec<_> = runtime
            .mcp
            .skill_sources()
            .into_iter()
            .map(|source| {
                let generation = state
                    .mcp_auth_generations
                    .get(source.server())
                    .copied()
                    .unwrap_or_default();
                (source, generation)
            })
            .collect();
        if sources.is_empty() {
            return None;
        }
        let model = runtime.exact_primary_model(&state.agent)?;
        Some(Self {
            window: app.review_window.load(Ordering::Acquire),
            session: state.session.as_ref().map(|row| (row.id, row.created_at)),
            mode: state.mode,
            agent: state.agent.clone(),
            model: (model.provider.clone(), model.id.clone()),
            sources,
        })
    }
}

impl AppRuntime {
    pub(crate) async fn list_mcp_skill_mentions(
        &self,
        workspace: &str,
    ) -> Result<McpSkillMentions, String> {
        let mut result = McpSkillMentions {
            workspace_path: workspace.to_string(),
            revision: None,
            items: Vec::new(),
        };
        let (runtime, owner, session) = {
            let mut state = self.inner.lock().await;
            let runtime = state.open_in_runtime(workspace).ok_or(CHANGED)?.clone();
            let Some(owner) = Owner::capture(self, &state, &runtime) else {
                state.mcp_mention_review = None;
                return Ok(result);
            };
            state.check_local_root(&runtime).map_err(|_| CHANGED)?;
            (
                runtime,
                owner,
                state.session.as_ref().map(SessionOwner::capture),
            )
        };

        // Registration and policy checks may read trusted local stores. Do
        // not hold the display lock over them or issue any MCP requests.
        let reader = Arc::clone(&runtime);
        let agent = (owner.agent != DEFAULT_AGENT_ID).then(|| owner.agent.clone());
        let items = tokio::task::spawn_blocking(move || {
            if session.is_some_and(|session| session.read(&reader).is_err()) {
                return Err(CHANGED);
            }
            Ok(reader
                .mcp_skill_mentions(agent.as_deref())
                .into_iter()
                .take(LIMIT)
                .map(|(id, server)| McpSkillMention { id, server })
                .collect::<Vec<_>>())
        })
        .await
        .map_err(|_| CHANGED)??;

        #[cfg(test)]
        {
            let hook = self.inner.lock().await.review_read_hook.take();
            if let Some(hook) = hook {
                hook();
            }
        }

        let mut state = self.inner.lock().await;
        if !state
            .open_in_runtime(workspace)
            .is_some_and(|current| Arc::ptr_eq(current, &runtime))
            || Owner::capture(self, &state, &runtime).as_ref() != Some(&owner)
        {
            return Err(CHANGED.into());
        }
        state.check_local_root(&runtime).map_err(|_| CHANGED)?;
        if items.is_empty() {
            state.mcp_mention_review = None;
            return Ok(result);
        }
        let identity = Arc::downgrade(&runtime);
        let revision = state
            .mcp_mention_review
            .as_ref()
            .filter(|review| {
                review.runtime.ptr_eq(&identity) && review.owner == owner && review.items == items
            })
            .map_or_else(Uuid::new_v4, |review| review.revision);
        result.revision = Some(revision);
        result.items = items.clone();
        state.mcp_mention_review = Some(Review {
            runtime: identity,
            owner,
            items,
            revision,
        });
        Ok(result)
    }
}
