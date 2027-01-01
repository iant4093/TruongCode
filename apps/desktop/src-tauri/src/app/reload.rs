//! The active display owns its runtime. Live turns retain their own runtime
//! until they finish. Reload the display without reopening a session or
//! substituting a different model, project or chat.
use super::{
    build_runner, build_runtime, retire_runtime, AppRuntime, ConfigError, EffortTarget,
    RuntimeError, WorkspaceSnapshot, DEFAULT_AGENT_ID,
};
use std::sync::{atomic::Ordering, Arc};
use tokio::sync::{MutexGuard, OwnedMutexGuard};

const CHANGED: &str = "The active chat changed. Reload the current workspace again.";
const BUSY: &str = "Finish the active turn or shell before reloading the workspace.";
const CONFIG: &str = "Could not reload the workspace. Check the project and global settings. Your previous settings are still active.";

fn reload_error(error: RuntimeError) -> String {
    // TOML errors may include the source line, including credentials.
    match error {
        RuntimeError::Config(ConfigError::UnknownModel { .. } | ConfigError::UnknownProvider { .. }) =>
            "The active model or provider is missing. Restore it or select a different model and reload.",
        RuntimeError::Config(ConfigError::MissingApiKey(_)) =>
            "The active provider needs a key. Check Providers in Settings and reload.",
        _ => CONFIG,
    }.to_owned()
}

impl AppRuntime {
    pub(crate) async fn reload_workspace(
        &self,
        target: EffortTarget,
    ) -> Result<WorkspaceSnapshot, String> {
        let serial = self.display_refresh.clone().lock_owned().await;
        self.begin_scoped_idle_transition(&[], BUSY).await?;
        self.finish_refresh(serial, Some(target)).await?;
        self.snapshot().await
    }

    fn pending_refresh(&self) -> bool {
        self.agents_dirty.load(Ordering::Acquire) || self.skills_dirty.load(Ordering::Acquire)
    }

    /// The turn can finish at any await. Inspect its busy bit and decide
    /// whether to refresh while holding the very same guard used to capture
    /// the view. A busy snapshot stays busy until we copy its turn identity.
    pub(super) async fn snapshot_state(&self) -> MutexGuard<'_, super::Inner> {
        let serial = self.display_refresh.clone().lock_owned().await;
        let mut state = self.inner.lock().await;
        if !self.pending_refresh()
            || state.user_shell.is_some()
            || Self::claim_idle_transition(&mut state, &[], BUSY).is_err()
        {
            return state;
        }
        drop(state);
        if let Err(error) = self.finish_refresh(serial, None).await {
            tracing::warn!(%error, "could not apply the deferred custom-agent/custom-skill refresh");
        }
        self.inner.lock().await
    }

    pub(super) async fn try_refresh_manager_runtime(&self) -> Result<bool, String> {
        let serial = self.display_refresh.clone().lock_owned().await;
        if !self.pending_refresh() || self.begin_scoped_idle_transition(&[], BUSY).await.is_err() {
            return Ok(false);
        }
        self.finish_refresh(serial, None).await.map(|_| true)
    }

    /// A paired request or a webview may disappear while the build is in
    /// progress. The task owns the reservation through rollback or adoption.
    async fn finish_refresh(
        &self,
        serial: OwnedMutexGuard<()>,
        target: Option<EffortTarget>,
    ) -> Result<(), String> {
        let Some(owner) = self.handle.upgrade() else {
            self.end_transition().await;
            return Err(CHANGED.into());
        };
        tokio::spawn(async move {
            let _serial = serial;
            owner.refresh_display(target.as_ref()).await
        })
        .await
        .map_err(|_| CONFIG.to_owned())?
    }

    async fn refresh_display(&self, target: Option<&EffortTarget>) -> Result<(), String> {
        // Claim only edits that predate the build. Saves made during the build
        // must remain pending even after a successful swap.
        let agents = self.agents_dirty.swap(false, Ordering::AcqRel);
        let skills = self.skills_dirty.swap(false, Ordering::AcqRel);
        let result = self.rebuild_display(target, None).await;
        if result.is_err() {
            if agents {
                self.agents_dirty.store(true, Ordering::Release);
            }
            if skills {
                self.skills_dirty.store(true, Ordering::Release);
            }
        }
        self.end_transition().await;
        result
    }

    pub(super) async fn rebuild_display(
        &self,
        target: Option<&EffortTarget>,
        addition: Option<&super::provider_models::Reload<'_>>,
    ) -> Result<(), String> {
        let (display, mode, owner) = {
            let state = self.inner.lock().await;
            let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
            if state.retired || target.is_some_and(|t| t.check(&state, runtime).is_err()) {
                return Err(CHANGED.into());
            }
            if state.user_shell.is_some() {
                return Err(BUSY.into());
            }
            let model = runtime.effective_model_for_agent(&state.agent);
            (
                Arc::clone(runtime),
                state.mode,
                EffortTarget::current(&state, runtime, model.id),
            )
        };
        let fresh = build_runtime(
            &self.options,
            &display.workspace_root,
            Some(display.model.id.clone()),
            mode,
            self.shared_repository(),
            self.shared_snapshot_for(&display.workspace_root),
        )
        .await
        .map_err(reload_error)?;
        let (old_bridge, old_runtime) = {
            let mut state = self.inner.lock().await;
            if state.retired
                || state.user_shell.is_some()
                || state.mode != mode
                || fresh.workspace_key != display.workspace_key
                || fresh.model.id != display.model.id
                || state
                    .runtime
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, &display))
                || owner.check(&state, &display).is_err()
                || owner.ensure_idle(&state).is_err()
                || addition.is_some_and(|review| !review.allows(self, &state, &display, &fresh))
            {
                drop(state);
                fresh.shutdown().await;
                return Err(CHANGED.into());
            }
            let draft = state.draft_effort(&display).cloned();
            // Worker metadata describes a past invocation. Only a root chat
            // has an editable primary that can disappear on disk.
            if state
                .session
                .as_ref()
                .is_none_or(|row| row.parent_id.is_none())
                && state.agent != DEFAULT_AGENT_ID
                && fresh.custom_primary_agent(&state.agent).is_none()
            {
                if let Some(session) = state.session.as_ref() {
                    if fresh
                        .repository
                        .set_session_agent(session.id, None)
                        .is_err()
                    {
                        drop(state);
                        fresh.shutdown().await;
                        return Err(CONFIG.into());
                    }
                }
                state.agent = DEFAULT_AGENT_ID.to_owned();
            }
            let (runtime, bridge) = self.adopt_display_runtime(fresh);
            state.draft_effort = draft.and_then(|d| d.for_reload(&runtime, &state.agent));
            state.runner = state
                .session
                .as_ref()
                .map(|row| Arc::new(build_runner(&runtime, row, &state.agent, state.mode)));
            (state.bridge.replace(bridge), state.replace_runtime(runtime))
        };
        retire_runtime(old_bridge, old_runtime).await;
        Ok(())
    }
}
