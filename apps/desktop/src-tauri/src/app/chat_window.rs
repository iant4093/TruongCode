//! Verify native window ownership against the live display at open and
//! check the durable identity independently on each subsequent read.
use super::AppRuntime;
use crate::chat_window::{Owner, Snapshot, UNAVAILABLE};
use opencode_storage::repository::ChatWindowMessage;

impl AppRuntime {
    pub(crate) fn window_repository(
        &self,
    ) -> Option<opencode_storage::repository::SqliteRepository> {
        self.shared_repository()
    }

    pub(crate) async fn check_window_origin(
        &self,
        owner: &Owner,
        displayed: bool,
    ) -> Result<(), String> {
        let state = self.inner.lock().await;
        let runtime = state.runtime.as_ref().ok_or(UNAVAILABLE)?;
        if state.retired
            || state.transitioning
            || state.display_switching
            || (displayed
                && (runtime.workspace_key != owner.workspace
                    || state.session.as_ref().is_none_or(|s| {
                        s.id != owner.id
                            || s.workspace_path != owner.workspace
                            || s.parent_id.is_some()
                            || s.created_at != owner.created_at
                    })))
        {
            return Err(UNAVAILABLE.into());
        }
        let owners = runtime
            .repository
            .unarchived_session_owners(&[owner.id], false)
            .map_err(|_| UNAVAILABLE)?;
        if !matches!(owners.as_slice(), [(_,path,at)] if path == &owner.workspace && *at == owner.created_at)
        {
            return Err(UNAVAILABLE.into());
        }
        Ok(())
    }

    pub(crate) async fn chat_window_snapshot(
        &self,
        owner: &Owner,
        live: Option<ChatWindowMessage>,
    ) -> Result<Snapshot, String> {
        let repository = self
            .require_runtime()
            .await
            .map_err(|_| UNAVAILABLE)?
            .repository
            .clone();
        let target = owner.clone();
        let mut history = tokio::task::spawn_blocking(move || {
            repository.chat_window_history(target.id, &target.workspace, target.created_at)
        })
        .await
        .map_err(|_| UNAVAILABLE)?
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAVAILABLE)?;
        let state = self.inner.lock().await;
        if state.retired {
            return Err(UNAVAILABLE.into());
        }
        let busy = state.session_turn_busy(owner.id);
        if let Some(live) = live.filter(|_| busy) {
            history.include_stream(live);
        }
        Ok(Snapshot::new(history, busy))
    }
}
