//! The main document can keep one native redo. Unlike a permanent rewind,
//! undo is bound to a separate class of confirmation and never degrades
//! into permanent removal when the recovery buffer cannot be acquired.
use super::{
    parse_session_id, reserve, restore_error, Action, AppRuntime, FileEffect, Inner, Owner,
    Preview, RewindPreview, WorkspaceSnapshot, BUSY, CHANGED,
};
use opencode_core::FileTracker;
use opencode_storage::snapshots::TurnRedo;
use serde::Serialize;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Serialize)]
pub(crate) struct Undone {
    pub(crate) snapshot: WorkspaceSnapshot,
    pub(crate) redo: RedoPreview,
}

#[derive(Serialize)]
pub(crate) struct RedoPreview {
    ticket: Uuid,
    restored_messages: usize,
    files: Vec<FileEffect>,
}

#[derive(Clone)]
pub(in crate::app) struct TurnSlot {
    ticket: Uuid,
    owner: Arc<Owner>,
    preview: Arc<RewindPreview>,
    redo: Arc<TurnRedo>,
}

impl TurnSlot {
    pub(super) fn new(owner: Arc<Owner>, preview: Arc<RewindPreview>, redo: TurnRedo) -> Self {
        Self {
            ticket: Uuid::new_v4(),
            owner,
            preview,
            redo: Arc::new(redo),
        }
    }

    pub(in crate::app) fn document(&self) -> u64 {
        self.owner.document
    }

    pub(super) fn preview(&self) -> RedoPreview {
        RedoPreview {
            ticket: self.ticket,
            restored_messages: self.redo.restored_messages(),
            files: self.redo.files().map(FileEffect::from_change).collect(),
        }
    }

    fn current(&self, state: &Inner) -> bool {
        self.owner.current(state) && state.session.as_ref() == Some(self.redo.session())
    }
}

impl Inner {
    pub(in crate::app) fn revoke_stale_turn_redo(&mut self) {
        if self
            .turn_redo
            .as_ref()
            .is_some_and(|slot| !slot.current(self))
        {
            self.turn_redo = None;
        }
    }
}

impl AppRuntime {
    pub(crate) async fn prepare_session_turn_undo(
        &self,
        session: &str,
        message: &str,
        workspace: &str,
    ) -> Result<Preview, String> {
        self.prepare_history_change(session, message, Some(workspace), Action::Undo)
            .await
    }

    pub(crate) async fn undo_session_turn(
        &self,
        session: &str,
        message: &str,
        ticket: Uuid,
    ) -> Result<Undone, String> {
        let (snapshot, redo) = self
            .confirm_history_change(session, message, Some(ticket), Action::Undo)
            .await?;
        Ok(Undone {
            snapshot,
            redo: redo.ok_or(CHANGED)?,
        })
    }

    pub(crate) async fn discard_turn_redo(&self, ticket: Uuid) {
        let mut state = self.inner.lock().await;
        if state.turn_redo.as_ref().is_some_and(|s| s.ticket == ticket) {
            state.turn_redo = None;
        }
    }

    pub(crate) async fn redo_session_turn(
        &self,
        session: &str,
        ticket: Uuid,
    ) -> Result<WorkspaceSnapshot, String> {
        let session = parse_session_id(session)?;
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        tokio::spawn(async move {
            host.begin_workspace_idle_transition(BUSY).await?;
            let result = host.restore_turn(session, ticket).await;
            host.end_transition().await;
            result?;
            let snapshot = host.snapshot().await?;
            if snapshot
                .session
                .as_ref()
                .is_none_or(|row| row.id != session)
            {
                return Err(CHANGED.into());
            }
            Ok(snapshot)
        })
        .await
        .map_err(|_| CHANGED)?
    }

    async fn restore_turn(&self, session: Uuid, ticket: Uuid) -> Result<(), String> {
        let (rt, slot) = {
            let state = self.inner.lock().await;
            let slot = state
                .turn_redo
                .as_ref()
                .filter(|s| {
                    s.ticket == ticket && s.owner.session.id == session && s.current(&state)
                })
                .ok_or(CHANGED)?;
            (state.runtime.clone().ok_or(CHANGED)?, slot.clone())
        };
        let _claim = reserve(&rt, slot.preview.review())?;
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        let checked = slot.clone();
        let runtime = rt.clone();
        tokio::task::spawn_blocking(move || {
            checked.owner.session.read(&runtime)?;
            checked
                .owner
                .allowed(&host, &runtime, checked.preview.review())
        })
        .await
        .map_err(|_| CHANGED)??;
        let runtime = rt.clone();
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        // A retry after a transient busy refusal can still use this receipt.
        // The successful transaction itself invalidates its database revision.
        let result = rt
            .snapshot_manager
            .redo_turn(&rt.repository, slot.redo, move || {
                slot.owner
                    .allowed(&host, &runtime, slot.preview.review())
                    .is_ok()
            })
            .await;
        rt.file_tracker.clear();
        let restored = result.map_err(restore_error)?;
        drop(self.refresh_restored_chat(&rt, restored).await?);
        Ok(())
    }
}
