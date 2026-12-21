//! Unsent choices stay on the current draft. Restoring a local draft never
//! writes global settings or creates a database row.
use super::{
    build_runtime, parse_reasoning_effort_arg, retire_runtime, AgentMode, AppRuntime, EffortTarget,
    Inner, ReasoningEffort, Runtime, WorkspaceSnapshot, DEFAULT_AGENT_ID,
};
use std::sync::{Arc, Weak};

const CHANGED: &str = "The new chat changed. Reopen the draft to restore its settings.";
const UNAVAILABLE: &str = "The saved model, agent or reasoning effort is no longer available.";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftSelection {
    pub model_id: String,
    pub agent: String,
    pub effective_model_id: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone)]
pub(super) struct DraftEffort {
    display: Weak<Runtime>,
    workspace: String,
    agent: String,
    model: String,
    pub(super) effort: Option<ReasoningEffort>,
}

impl DraftEffort {
    /// A reload replaces the display even if its selection still matches.
    /// A new project rule or a changed primary supersedes the old draft.
    pub(super) fn for_reload(mut self, runtime: &Arc<Runtime>, agent: &str) -> Option<Self> {
        if runtime.loaded.config.project_effort || self.for_turn(runtime, agent, false).is_err() {
            return None;
        }
        self.display = Arc::downgrade(runtime);
        Some(self)
    }

    /// The turn runs on a new runtime. Check the primary again at admission
    /// in case the catalog or agent changed after the draft was restored.
    pub(super) fn for_turn(
        &self,
        runtime: &Runtime,
        agent: &str,
        temporary_model: bool,
    ) -> Result<(String, Option<ReasoningEffort>), String> {
        let model = runtime
            .loaded
            .catalog
            .model(&self.model)
            .ok_or(UNAVAILABLE)?;
        if self.workspace != runtime.workspace_key
            || agent != self.agent
            || (!temporary_model && runtime.effective_model_for_agent(agent).id != model.id)
            || self
                .effort
                .is_some_and(|level| !model.reasoning_efforts().contains(&level))
        {
            return Err(UNAVAILABLE.into());
        }
        Ok((self.model.clone(), self.effort))
    }
}

impl Inner {
    pub(super) fn draft_effort(&self, display: &Arc<Runtime>) -> Option<&DraftEffort> {
        self.draft_effort.as_ref().filter(|choice| {
            self.session.is_none()
                && !display.loaded.config.project_effort
                && choice.agent == self.agent
                && choice.display.ptr_eq(&Arc::downgrade(display))
        })
    }
}

impl DraftSelection {
    fn resolve(
        &self,
        runtime: &Runtime,
        mode: AgentMode,
    ) -> Result<(String, Option<Option<ReasoningEffort>>), String> {
        if runtime.model.id != self.model_id
            || runtime.model.retirement_notice().is_some()
            || (self.agent != DEFAULT_AGENT_ID
                && (mode == AgentMode::Explore
                    || runtime.custom_primary_agent(&self.agent).is_none()))
        {
            return Err(UNAVAILABLE.into());
        }
        let model = runtime.effective_model_for_agent(&self.agent);
        if model.retirement_notice().is_some()
            || self
                .effective_model_id
                .as_ref()
                .is_some_and(|id| *id != model.id)
        {
            return Err(UNAVAILABLE.into());
        }
        let effort = match self.effort.as_deref() {
            None => None,
            Some(_) if runtime.loaded.config.project_effort => None,
            Some(value) => {
                let effort = parse_reasoning_effort_arg(Some(value)).map_err(|_| UNAVAILABLE)?;
                if effort.map_or("default", ReasoningEffort::as_str) != value
                    || effort.is_some_and(|level| !model.reasoning_efforts().contains(&level))
                {
                    return Err(UNAVAILABLE.into());
                }
                Some(effort)
            }
        };
        Ok((model.id, effort))
    }
}

impl AppRuntime {
    /// Restore all choices together. The target describes the draft showing
    /// before restoration, including a custom primary's effective model.
    pub async fn restore_new_thread_selection(
        &self,
        target: EffortTarget,
        selection: DraftSelection,
    ) -> Result<WorkspaceSnapshot, String> {
        if target.session_id.is_some() {
            return Err(CHANGED.into());
        }
        self.begin_scoped_idle_transition(&[], CHANGED).await?;
        let result = self.apply_draft_selection(target, selection).await;
        self.end_transition().await;
        result?;
        self.snapshot().await
    }

    async fn apply_draft_selection(
        &self,
        target: EffortTarget,
        selection: DraftSelection,
    ) -> Result<(), String> {
        let (display, mode) = {
            let state = self.inner.lock().await;
            let runtime = state
                .runtime
                .as_ref()
                .ok_or_else(|| state.unavailable_error())?;
            if state.retired || target.check(&state, runtime).is_err() {
                return Err(CHANGED.into());
            }
            if runtime
                .loaded
                .catalog
                .model(&selection.model_id)
                .is_none_or(|model| model.retirement_notice().is_some())
            {
                return Err(UNAVAILABLE.into());
            }
            (Arc::clone(runtime), state.mode)
        };
        let mut rebuilt = if display.model.id == selection.model_id {
            None
        } else {
            Some(
                build_runtime(
                    &self.options,
                    &display.workspace_root,
                    Some(selection.model_id.clone()),
                    mode,
                    self.shared_repository(),
                    self.shared_snapshot_for(&display.workspace_root),
                )
                .await
                .map_err(|_| UNAVAILABLE)?,
            )
        };
        let (model, effort) = match selection.resolve(rebuilt.as_ref().unwrap_or(&display), mode) {
            Ok(values) => values,
            Err(error) => {
                if let Some(runtime) = rebuilt {
                    runtime.shutdown().await;
                }
                return Err(error);
            }
        };
        let mut state = self.inner.lock().await;
        if state.retired
            || state.mode != mode
            || state.pending_new_session
            || state
                .runtime
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(&display, current))
            || target.check(&state, &display).is_err()
        {
            drop(state);
            if let Some(runtime) = rebuilt {
                runtime.shutdown().await;
            }
            return Err(CHANGED.into());
        }
        let mut old = None;
        let active = if let Some(runtime) = rebuilt.take() {
            let (new_runtime, bridge) = self.adopt_display_runtime(runtime);
            old = Some((
                state.bridge.replace(bridge),
                state.runtime.replace(Arc::clone(&new_runtime)),
            ));
            new_runtime
        } else {
            display
        };
        state.goal_review = None;
        state.agent = selection.agent.clone();
        state.draft_effort = effort.map(|level| DraftEffort {
            display: Arc::downgrade(&active),
            workspace: active.workspace_key.clone(),
            agent: selection.agent,
            model,
            effort: level,
        });
        drop(state);
        if let Some((bridge, runtime)) = old {
            retire_runtime(bridge, runtime).await;
        }
        Ok(())
    }
}
