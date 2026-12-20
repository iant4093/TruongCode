//! Reserve the displayed repository without cancelling any running turn.

use super::{AppRuntime, Inner, Runtime};
use crate::worktrees::{WorktreeError, WorktreeInfo};
use std::sync::Arc;

impl Inner {
    pub(super) fn check_worktree_removal(&self) -> Result<(), String> {
        if self.removing_worktree.strong_count() != 0 {
            return Err("A worktree is being removed. Wait a moment and try again.".into());
        }
        Ok(())
    }

    pub(super) fn reserve_worktree_removal(
        &mut self,
        runtime: &Arc<Runtime>,
    ) -> Result<Arc<()>, WorktreeError> {
        if self.retired
            || self.transitioning
            || self.display_switching
            || self.user_shell.is_some()
            || self.removing_worktree.strong_count() != 0
            || self
                .runtime
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(current, runtime))
        {
            return Err(WorktreeError::RemoveFailed(
                "The active workspace changed or is busy. Refresh the list and try again.".into(),
            ));
        }
        let guard = Arc::new(());
        self.removing_worktree = Arc::downgrade(&guard);
        Ok(guard)
    }
}

impl AppRuntime {
    // A model's private worktree inventory never enters this cache.
    pub(super) async fn remember_worktrees(
        &self,
        display: &Arc<Runtime>,
        rows: &[WorktreeInfo],
        replace: bool,
    ) {
        let mut state = self.inner.lock().await;
        if state.retired
            || state
                .runtime
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(display, current))
        {
            return;
        }
        if replace {
            state.displayed_worktrees.clear();
        }
        for row in rows {
            state
                .displayed_worktrees
                .insert(row.path.clone(), row.clone());
        }
    }
}

pub(super) fn verify_row(
    reviewed: Option<&WorktreeInfo>,
    current: &WorktreeInfo,
) -> Result<(), WorktreeError> {
    // Switching to the primary checkout is allowed. All other facts about
    // the selected worktree must still match the user's list.
    if reviewed.is_some_and(|row| {
        row.path == current.path
            && row.branch == current.branch
            && row.head == current.head
            && row.is_main == current.is_main
            && row.detached == current.detached
            && row.prunable == current.prunable
            && row.locked == current.locked
    }) {
        Ok(())
    } else {
        Err(WorktreeError::RemoveFailed(
            "The checkout changed or was not listed. Refresh Worktrees and try again.".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::test_support::RecordingSink;
    use crate::tests::{MockProvider, WorkspaceFixture};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worktree_removal_reservation_serializes_display_changes_and_expires_with_its_owner() {
        let provider = MockProvider::start(vec![]).await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        let app = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
        let display = app.require_runtime().await.unwrap();
        let nested = display.workspace_root.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let guard = app
            .inner
            .lock()
            .await
            .reserve_worktree_removal(&display)
            .unwrap();
        let error = app
            .open_workspace(&nested.to_string_lossy())
            .await
            .unwrap_err();
        assert!(error.contains("being removed"), "{error}");
        assert!(Arc::ptr_eq(&display, &app.require_runtime().await.unwrap()));
        assert!(app
            .inner
            .lock()
            .await
            .reserve_worktree_removal(&display)
            .is_err());
        drop(guard);
        app.open_workspace(&nested.to_string_lossy()).await.unwrap();
        assert!(app
            .inner
            .lock()
            .await
            .reserve_worktree_removal(&display)
            .is_err());
        app.shutdown().await;
    }
}
