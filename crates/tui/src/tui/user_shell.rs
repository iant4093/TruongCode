//! Run a user's one-shot command through the active agent's shell tool. Local
//! output is transient and never becomes model context or exported messages.

use super::{AgentMode, Background, Host, NoticeKind, UserShell, Uuid};

use opencode_core::permission::{PermissionAction, PermissionDecision};
use opencode_storage::repository::SessionRecord;

impl Host {
    pub(super) fn local_owner(&self) -> Option<SessionRecord> {
        let session = self.session_id;
        let config = self.runner.config();
        if self.quitting
            || self.terminal_action.is_some()
            || self.turn_runner.is_some()
            || self.subtask.is_some()
            || self.state.cancelling
            || self.runner.is_cancelled()
            || self.state.session_id != Some(session)
            || self.state.worker_parent.is_some()
            || self.state.mode != self.runner.mode()
            || self.state.active_agent != self.active_agent
            || self.state.displayed_model() != config.model.id
            || config.session_id != session
            || config.workspace_root != self.runtime.workspace_root
            || !self.workspace_identity_matches()
        {
            return None;
        }
        let row = self.runtime.repository.get_session(session).ok()??;
        (row.mode == self.state.mode
            && row.model_id == self.state.model_id
            && self.state.tabs.find(session)?.owns(&row))
        .then_some(row)
    }

    pub(super) fn can_grant_user_shell(&self, request: Uuid, decision: PermissionDecision) -> bool {
        let Some(modal) = self.state.pending_permission.as_ref() else {
            return false;
        };
        if !self.state.busy
            || self.active_job.is_none()
            || modal.request.id != request
            || modal.request.session_id != self.session_id
            || modal.answered != Some(decision)
            || self.local_owner().is_none()
        {
            return false;
        }
        match self.state.user_shell {
            UserShell::Running => {
                decision == PermissionDecision::Allow
                    && self.state.mode == AgentMode::Build
                    && modal.request.action == PermissionAction::Shell
                    && self
                        .shell_access
                        .as_ref()
                        .is_some_and(|access| access.current())
            }
            UserShell::ChangingDirectory => {
                modal.request.action == PermissionAction::Read
                    && self
                        .directory_access
                        .as_ref()
                        .is_some_and(|access| access.current())
            }
            _ => false,
        }
    }

    pub(super) fn start_user_shell(&mut self, session: Uuid) {
        if self.state.user_shell != UserShell::Editing
            || self.state.picker_barrier
            || self.active_job.is_some()
            || self.state.busy
            || self.state.has_files()
            || self.state.worker_parent.is_some()
            || self.state.session_id != Some(session)
            || self.session_id != session
            || self.state.mode != AgentMode::Build
            || self.runner.mode() != AgentMode::Build
            || self.state.pending_permission.is_some()
            || self.state.pending_secret.is_some()
            || self.state.pending_question.is_some()
            || !self.state.overlay.is_none()
        {
            return;
        }
        if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        let command = self.state.composer.text();
        let owner = self.local_owner();
        if self.typed_shell == Some(session)
            && self.state.workspace_root == self.runtime.workspace_root
            && owner.as_ref().is_some_and(|owner| {
                self.runtime.can_keep_unavailable_shell(
                    &self.runner,
                    owner,
                    self.active_agent.as_deref(),
                    &command,
                )
            })
        {
            // Leave the private editor, selection and cursor intact. Drain
            // queued keys before a visible frame can rearm plain Enter.
            self.state.picker_barrier = true;
            self.state.suppress_repeat = true;
            self.state.push_notice(
                NoticeKind::Warning,
                "The active agent does not expose the shell tool. Command kept. Esc discards it.",
            );
            return;
        }
        self.typed_shell = None;
        let execute = owner
            .ok_or("The active chat changed. Reopen it before running a command.")
            .and_then(|owner| {
                self.runtime.prepare_user_shell(
                    &self.runner,
                    &owner,
                    self.active_agent.as_deref(),
                    command,
                )
            });
        let execute = match execute {
            Ok(_) if !self.workspace_identity_matches() => {
                self.state.composer.start_shell_edit();
                self.state.push_notice(
                    NoticeKind::Warning,
                    "The project changed. Reopen it before running a command.",
                );
                return;
            }
            Ok(prepared) => {
                self.state.composer.clear();
                self.shell_access = Some(prepared.access);
                prepared.execute
            }
            Err(error) => {
                // Discard the rejected line, but keep future shell edits
                // out of the normal draft's undo history until Esc.
                self.state.composer.start_shell_edit();
                self.state.push_notice(NoticeKind::Warning, error);
                return;
            }
        };
        self.state.user_shell = UserShell::Running;
        self.state.followups.pause();
        self.state.busy = true;
        self.state.cancelling = false;
        self.state.follow_latest();
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let (kind, text) = match execute.await {
                Ok(result) if result.success => (NoticeKind::Success, result.output),
                Ok(result) => (NoticeKind::Error, result.output),
                Err(error) => (NoticeKind::Warning, error.to_owned()),
            };
            let _ = sender.send(Background::UserShell {
                job_id,
                session,
                kind,
                text,
            });
        });
    }

    pub(super) fn finish_user_shell(
        &mut self,
        job_id: u64,
        session: Uuid,
        kind: NoticeKind,
        text: String,
    ) {
        if self.active_job != Some(job_id)
            || self.session_id != session
            || !self.state.user_shell.running()
        {
            return;
        }
        self.drain_events();
        self.active_job = None;
        self.shell_access = None;
        self.directory_access = None;
        self.state.busy = false;
        self.state.cancelling = false;
        let directory = self.state.user_shell == UserShell::ChangingDirectory;
        self.state.user_shell = UserShell::Off;
        if directory {
            if self.runner.is_cancelled() {
                let _ = self.directory_runner_owner();
            }
            if let Some(redo) = self.directory_redo.take() {
                if kind != NoticeKind::Success {
                    self.restore_turn_redo(*redo);
                }
            }
        } else if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        self.state.push_notice(kind, text);
    }
}
