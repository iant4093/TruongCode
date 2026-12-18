//! Run a user's one-shot command through the active agent's shell tool. Local
//! output is transient and never becomes model context or exported messages.

use opencode_core::tool::{ToolContext, ToolError, ToolOutput};
use serde_json::json;

use super::{AgentMode, Background, Host, NoticeKind, UserShell, Uuid};
use crate::tui::markdown::sanitize;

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
        let command = self.state.composer.text();
        if command.trim().is_empty() || command.chars().any(char::is_control) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Enter one command without control characters.",
            );
            return;
        }
        if !matches!(
            self.runtime.repository.get_session(session),
            Ok(Some(row)) if row.parent_id.is_none() && row.workspace_path == self.runtime.workspace_key && row.mode == AgentMode::Build
        ) {
            self.state.push_notice(
                NoticeKind::Warning,
                "Reopen a Build session in this workspace to run a shell command.",
            );
            return;
        }
        if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        let config = self.runner.config();
        if config.session_id != session || self.runner.is_cancelled() {
            return;
        }
        // Use the filtered, redacting registry and requester from this runner.
        // A custom primary can remove bash entirely or narrow its permissions.
        let Some(tool) = config
            .tools
            .iter()
            .find(|tool| tool.name() == "bash")
            .cloned()
        else {
            self.state.push_notice(
                NoticeKind::Warning,
                "The active agent does not expose the shell tool.",
            );
            return;
        };
        let Ok(working_dir) = crate::runtime::cd::current(
            &self.runtime.repository,
            session,
            &config.workspace_root,
            &config.working_dir,
        ) else {
            self.state.push_notice(
                NoticeKind::Warning,
                "The session directory is unavailable. Reset it before running a command.",
            );
            return;
        };
        // A command is the permission target. Require variable references
        // instead of exposing a stored literal value in an approval request.
        let Ok(mut secrets) = self.secret_store.redaction_values(&config.workspace_root) else {
            self.state.push_notice(
                NoticeKind::Error,
                "Cannot verify the workspace secret store. Command not run.",
            );
            return;
        };
        // Prefer longer matches and process duplicate global/project values
        // once, including extremely short values such as a single asterisk.
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        if secrets.iter().any(|s| !s.is_empty() && command.contains(s)) {
            self.state.composer.clear();
            self.state.push_notice(
                NoticeKind::Warning,
                "Use the environment variable instead of typing a saved secret.",
            );
            return;
        }
        let ctx = ToolContext {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: format!("local-{}", Uuid::new_v4()),
            workspace_root: config.workspace_root.clone(),
            working_dir,
            agent_mode: AgentMode::Build,
            cancel: config.cancel.child_token(),
            file_tracker: config.file_tracker.clone(),
            snapshots: config.snapshots.clone(),
            lsp_client: config.lsp_client.clone(),
            permission_requester: config.permission_requester.clone(),
            events: config.events.clone(),
        };
        self.state.composer.clear();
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
        let history = self.runtime.snapshot_history.clone();
        let snapshots = self.runtime.snapshot_manager.clone();
        tokio::spawn(async move {
            let tracker = ctx.file_tracker.clone();
            let execute = opencode_tools::bash::with_foreground_launch(
                tool.execute(json!({"command": command}), &ctx),
                move || {
                    // A command can change files even if it later fails or is
                    // cancelled. Approval and PTY allocation alone cannot.
                    history.invalidate_redo(&snapshots, session);
                    tracker.clear();
                },
            );
            let result = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
                result = execute => result,
            };
            let (kind, text) = format_result(result, &secrets);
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
            || self.state.user_shell != UserShell::Running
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

// Never display ToolError verbatim. It can contain the full command or a
// permission target. Successful output already passed BashTool's secret filter.
fn format_result(
    result: Result<ToolOutput, ToolError>,
    secrets: &[String],
) -> (NoticeKind, String) {
    match result {
        Ok(output) => {
            let kind = if output.metadata["exit_code"].as_u64() == Some(0) {
                NoticeKind::Success
            } else {
                NoticeKind::Error
            };
            let mut content = sanitize(&output.content);
            // Also cover short values below the shared model-facing threshold
            // and secrets reconstructed when terminal controls are stripped.
            for value in secrets.iter().filter(|value| !value.is_empty()) {
                if content.contains(value) {
                    content = content.replace(value, "***");
                }
            }
            let mut lines = content.lines();
            let mut message = String::from("Local shell");
            for line in lines.by_ref().take(120) {
                message.push('\n');
                message.push_str(line);
            }
            if output.truncated || lines.next().is_some() {
                message.push_str("\nOutput truncated.");
                if let Some(code) = output.metadata["exit_code"].as_u64() {
                    message.push_str(&format!(" Exit code: {code}"));
                }
            }
            (kind, message)
        }
        Err(ToolError::PermissionDenied { .. }) => {
            (NoticeKind::Warning, "Shell permission denied.".into())
        }
        Err(ToolError::Cancelled) => (NoticeKind::Warning, "Shell command cancelled.".into()),
        Err(ToolError::Timeout(_)) => (NoticeKind::Error, "Shell command timed out.".into()),
        Err(_) => (NoticeKind::Error, "Could not run the shell command.".into()),
    }
}
