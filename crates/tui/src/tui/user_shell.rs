//! Run a user's one-shot command through the active agent's shell tool. Local
//! output is transient and never becomes model context or exported messages.

use super::{AgentMode, Background, Host, NoticeKind, UserShell, Uuid};

impl Host {
    pub(super) fn start_user_shell(&mut self, session: Uuid) {
        if self.state.user_shell != UserShell::Editing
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
        let execute = self
            .runtime
            .prepare_user_shell(&self.runner, session, command);
        self.state.composer.clear();
        let execute = match execute {
            Ok(execute) => execute,
            Err(error) => {
                self.state.push_notice(NoticeKind::Warning, error);
                return;
            }
        };
        self.state.user_shell = UserShell::Running;
        self.state.followups.pause();
        self.state.busy = true;
        self.state.cancelling = false;
        self.state.follow_latest = true;
        self.state.scroll_back = 0;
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
        self.state.busy = false;
        self.state.cancelling = false;
        self.state.user_shell = UserShell::Off;
        if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        self.state.push_notice(kind, text);
    }
}
