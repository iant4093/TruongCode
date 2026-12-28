//! The main document can keep one native redo. Unlike a permanent rewind,
//! undo is bound to a separate class of confirmation and never degrades
//! into permanent removal when the recovery buffer cannot be acquired.
use super::{
    parse_session_id, reserve, restore_error, Action, AppRuntime, FileEffect, Inner, Owner,
    Preview, RewindPreview, WorkspaceSnapshot, BUSY, CHANGED,
};
use crate::app::{request_draft, Runtime};
use opencode_core::{FileTracker, MessagePart};
use opencode_storage::snapshots::TurnRedo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
    #[serde(skip_serializing_if = "Option::is_none")]
    keeps_files: Option<bool>,
}

/// Keep-files requests replace the legacy workspace or ticket field. An
/// older host that ignores the new field cannot run a file-aware command.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct KeepFiles {
    expected_workspace: String,
    session_created_at: i64,
    message_created_at: i64,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeepTicket {
    ticket: Uuid,
}

pub(crate) fn turn_ticket(
    ticket: Option<Uuid>,
    keep: Option<KeepTicket>,
) -> Result<(Uuid, bool), String> {
    match (ticket, keep) {
        (Some(ticket), None) => Ok((ticket, false)),
        (None, Some(keep)) => Ok((keep.ticket, true)),
        _ => Err(CHANGED.into()),
    }
}

pub(super) struct KeepPrompt {
    chat: request_draft::Owner,
    created: i64,
    digest: String,
}

impl KeepPrompt {
    pub(super) fn capture(
        host: &AppRuntime,
        state: &Inner,
        session: Uuid,
        request: &KeepFiles,
    ) -> Result<Self, String> {
        if request.sha256.len() != 64
            || state.turn_redo.is_some()
            || state.request_draft.strong_count() != 0
        {
            return Err(CHANGED.into());
        }
        let chat = request_draft::Owner::capture(
            state,
            host,
            &request.expected_workspace,
            session,
            request.session_created_at,
        )
        .filter(|chat| chat.current(state, host))
        .ok_or(CHANGED)?;
        Ok(Self {
            chat,
            created: request.message_created_at,
            digest: request.sha256.clone(),
        })
    }

    pub(super) fn check(&self, runtime: &Runtime, id: Uuid) -> Result<(), String> {
        let prompt = self
            .chat
            .read(runtime, id, self.created, None)
            .map_err(|_| CHANGED)?;
        let [MessagePart::Text { text }] = prompt.parts.as_slice() else {
            return Err(CHANGED.into());
        };
        if text.encode_utf16().count() > 50_000
            || format!("{:x}", Sha256::digest(text.as_bytes())) != self.digest
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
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
            keeps_files: self.preview.keeps_files().then_some(true),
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
        workspace: Option<&str>,
        keep: Option<KeepFiles>,
    ) -> Result<Preview, String> {
        match (workspace, keep) {
            (Some(path), None) => {
                self.prepare_history_change(session, message, Some(path), Action::Undo, None)
                    .await
            }
            (None, Some(request)) => {
                self.prepare_history_change(
                    session,
                    message,
                    Some(&request.expected_workspace),
                    Action::KeepFiles,
                    Some(&request),
                )
                .await
            }
            _ => Err(CHANGED.into()),
        }
    }

    pub(crate) async fn undo_session_turn(
        &self,
        session: &str,
        message: &str,
        ticket: Uuid,
        keep_files: bool,
    ) -> Result<Undone, String> {
        let action = if keep_files {
            Action::KeepFiles
        } else {
            Action::Undo
        };
        let (snapshot, redo) = self
            .confirm_history_change(session, message, Some(ticket), action)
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
        keep_files: bool,
    ) -> Result<WorkspaceSnapshot, String> {
        let session = parse_session_id(session)?;
        let host = self.handle.upgrade().ok_or(CHANGED)?;
        tokio::spawn(async move {
            host.begin_workspace_idle_transition(BUSY).await?;
            let result = host.restore_turn(session, ticket, keep_files).await;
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

    async fn restore_turn(
        &self,
        session: Uuid,
        ticket: Uuid,
        keep_files: bool,
    ) -> Result<(), String> {
        let (rt, slot) = {
            let state = self.inner.lock().await;
            let slot = state
                .turn_redo
                .as_ref()
                .filter(|s| {
                    s.ticket == ticket
                        && s.preview.keeps_files() == keep_files
                        && s.owner.session.id == session
                        && s.current(&state)
                })
                .ok_or(CHANGED)?;
            (state.runtime.clone().ok_or(CHANGED)?, slot.clone())
        };
        let _claim = reserve(&rt, slot.preview.review(), slot.owner.action)?;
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
        if !keep_files {
            rt.file_tracker.clear();
        }
        let restored = result.map_err(restore_error)?;
        drop(self.refresh_restored_chat(&rt, restored).await?);
        Ok(())
    }
}
