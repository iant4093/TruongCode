//! The picker binds the settings document to the runtime that supplied
//! its public choices. Agent prompts, policies and unavailable identifiers
//! never travel back from the WebView.
use super::{agent_labels, agent_model, AppRuntime, Runtime, SettingsOverview};
use crate::dto::{NewChatAgentChoice, NewChatAgentSettings};
use opencode_core::AgentMode;
use std::sync::{atomic::Ordering, Arc, Weak};
use uuid::Uuid;

pub(crate) const CHANGED: &str =
    "The new chat choices changed. Refresh Settings and choose the agent again.";
const BUSY: &str = "Wait for running chats to finish before changing the default agent.";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub(crate) workspace_path: String,
    pub(crate) revision: String,
    pub(crate) agent: String,
}

#[derive(Clone)]
pub(super) struct Review {
    owner: Weak<Runtime>,
    window: u64,
    previous: blake3::Hash,
    view: NewChatAgentSettings,
}

fn previous(raw: &toml::Table) -> Option<blake3::Hash> {
    serde_json::to_vec(&raw.get("default_agent"))
        .ok()
        .map(|bytes| blake3::hash(&bytes))
}

fn choices(runtime: &Runtime) -> Vec<NewChatAgentChoice> {
    let labels = agent_labels::Labels::read(runtime);
    let mut choices = [("build", AgentMode::Build), ("plan", AgentMode::Plan)]
        .into_iter()
        .map(|(id, mode)| NewChatAgentChoice {
            id: id.into(),
            model_id: runtime
                .loaded
                .resolve_mode_model(mode)
                .ok()
                .map(|route| &route.model.id)
                .filter(|name| labels.allows(name))
                .cloned(),
        })
        .collect::<Vec<_>>();
    let mut custom = runtime
        .primary_agents()
        .into_iter()
        .map(|candidate| &candidate.definition)
        .filter(|agent| {
            agent.can_be_default_primary()
                && runtime.loaded.custom_agents.get(&agent.name) == Some(*agent)
                && labels.public_choice(&agent.name, agent.model.as_deref())
        })
        .map(|agent| NewChatAgentChoice {
            id: agent.name.clone(),
            model_id: agent.model.clone(),
        })
        .collect::<Vec<_>>();
    custom.sort_by(|a, b| a.id.cmp(&b.id));
    choices.extend(custom);
    choices
}

pub(super) fn issue(
    slot: &mut Option<Review>,
    runtime: &Arc<Runtime>,
    window: u64,
    raw: &toml::Table,
) -> Option<NewChatAgentSettings> {
    let previous = previous(raw)?;
    let choices = choices(runtime);
    let owner = Arc::downgrade(runtime);
    if let Some(live) = slot.as_ref().filter(|entry| {
        entry.window == window
            && entry.owner.ptr_eq(&owner)
            && entry.previous == previous
            && entry.view.choices == choices
    }) {
        return Some(live.view.clone());
    }
    let selected = match raw.get("default_agent") {
        None => Some("build".to_owned()),
        Some(value) => value.as_str().and_then(|id| {
            choices
                .iter()
                .find(|choice| choice.id == id.trim())
                .map(|choice| choice.id.clone())
        }),
    };
    let view = NewChatAgentSettings {
        workspace_path: runtime.workspace_key.clone(),
        revision: Uuid::new_v4().to_string(),
        selected,
        choices,
    };
    *slot = Some(Review {
        owner,
        window,
        previous,
        view: view.clone(),
    });
    Some(view)
}

const FAILED: &str = "Could not save the new chat default. Check Settings and try again.";
const UNAVAILABLE: &str =
    "Choose a configured model for this mode before changing the default agent.";

// Startup resolves the base model before applying any custom override.
// Don't leave the user with a preference that can't open a new workspace.
fn check_route(runtime: &Runtime, agent: &str) -> Result<(), &'static str> {
    let mode = if agent == "plan" {
        AgentMode::Plan
    } else {
        AgentMode::Build
    };
    let route = runtime
        .loaded
        .resolve_mode_model(mode)
        .map_err(|_| UNAVAILABLE)?;
    if route.model.retired_replacement.is_some()
        || runtime
            .loaded
            .resolve_api_key_for_provider(&route.provider.id)
            .is_err()
    {
        return Err(UNAVAILABLE);
    }
    if !matches!(agent, "build" | "plan") {
        agent_model::select(runtime, agent).map_err(|_| CHANGED)?;
    }
    Ok(())
}

impl AppRuntime {
    pub(crate) async fn set_default_agent(
        &self,
        request: Selection,
    ) -> Result<SettingsOverview, String> {
        let (runtime, review) = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.to_owned());
            }
            let runtime = state.runtime.clone().ok_or(CHANGED)?;
            let review = state.primary_review.clone().ok_or(CHANGED)?;
            if request.workspace_path != runtime.workspace_key
                || request.revision != review.view.revision
                || self.review_window.load(Ordering::Acquire) != review.window
                || !review.owner.ptr_eq(&Arc::downgrade(&runtime))
                || !review
                    .view
                    .choices
                    .iter()
                    .any(|row| row.id == request.agent)
            {
                return Err(CHANGED.into());
            }
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            (runtime, review)
        };
        let result: Result<(), &'static str> = async {
            let (text, raw) =
                super::read_global_config_with_source(&runtime.loaded.paths.global_config)
                    .map_err(|_| FAILED)?;
            if previous(&raw) != Some(review.previous) {
                return Err(CHANGED);
            }
            let unchanged = review.view.selected.as_deref() == Some(&request.agent);
            if !unchanged {
                check_route(&runtime, &request.agent)?;
            }
            if !runtime.handoff_settings_current()
                || choices(&runtime) != review.view.choices
                || self.review_window.load(Ordering::Acquire) != review.window
            {
                return Err(CHANGED);
            }
            if unchanged {
                return Ok(());
            }
            let next = crate::settings::edit_default_agent(
                text.as_deref().unwrap_or_default(),
                raw,
                &request.agent,
            )
            .ok_or(FAILED)?;
            Box::pin(self.rebuild_with_config(
                &runtime,
                text.as_deref(),
                Some(&next),
                "default agent",
            ))
            .await
            .map_err(|_| FAILED)
        }
        .await;
        self.end_transition().await;
        result?;
        self.settings_overview()
            .await
            .map_err(|_| FAILED.to_owned())
    }
}
