//! One-shot user commands shared by both interfaces. No messages or model calls.
use opencode_core::agent::AgentRunner;
use opencode_core::{AgentMode, ToolContext, ToolError, ToolOutput};
use opencode_integrations::env_secrets::EnvSecretStore;
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

use crate::tui::markdown::sanitize;

/// A transient, plain-text command result. Never return raw tool errors,
/// which could include the full command or permission target.
#[derive(Debug, Serialize)]
pub struct ShellResult {
    pub success: bool,
    pub output: String,
}

impl super::Runtime {
    /// The caller must reserve the idle session until this future completes.
    /// Use the active primary agent's filtered tool registry and requester.
    pub fn prepare_user_shell(
        &self,
        runner: &AgentRunner,
        session: Uuid,
        command: String,
    ) -> Result<
        impl std::future::Future<Output = Result<ShellResult, &'static str>> + Send + 'static,
        &'static str,
    > {
        if command.trim().is_empty()
            || command.chars().any(char::is_control)
            || command.contains(['\u{2028}', '\u{2029}'])
            || command.len() > 32_768
        {
            return Err("Enter one command up to 32 KiB without control characters.");
        }
        let config = runner.config();
        if config.session_id != session
            || config.workspace_root != self.workspace_root
            || runner.is_cancelled()
            || runner.mode() != AgentMode::Build
            || !matches!(self.repository.get_session(session), Ok(Some(row))
                if row.parent_id.is_none() && row.workspace_path == self.workspace_key
                    && row.mode == AgentMode::Build)
        {
            return Err("Reopen a Build session in this workspace to run a shell command.");
        }
        let tool = config
            .tools
            .iter()
            .find(|tool| tool.name() == "bash")
            .cloned()
            .ok_or("The active agent does not expose the shell tool.")?;
        let working_dir = super::cd::current(
            &self.repository,
            session,
            &config.workspace_root,
            &config.working_dir,
        )
        .map_err(|_| "The session directory is unavailable. Reset it before running a command.")?;
        // The command becomes the permission target. Require variable names
        // instead of exposing a saved literal in a permission request.
        let mut secrets = EnvSecretStore::from_paths(&self.loaded.paths)
            .redaction_values(&config.workspace_root)
            .map_err(|_| "Cannot verify the workspace secret store. Command not run.")?;
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        let auth = self
            .loaded
            .auth_store()
            .load()
            .map_err(|_| "Cannot verify saved credentials. Command not run.")?;
        if auth.contains_saved_key(&command)
            || secrets.iter().any(|s| !s.is_empty() && command.contains(s))
        {
            return Err("Use the environment variable instead of typing a saved secret.");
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
        let history = self.snapshot_history.clone();
        let snapshots = self.snapshot_manager.clone();
        Ok(async move {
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
            format_result(result, &secrets)
        })
    }
}

fn format_result(
    result: Result<ToolOutput, ToolError>,
    secrets: &[String],
) -> Result<ShellResult, &'static str> {
    match result {
        Ok(output) => {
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
            Ok(ShellResult {
                success: output.metadata["exit_code"].as_u64() == Some(0),
                output: message,
            })
        }
        Err(ToolError::PermissionDenied { .. }) => Err("Shell permission denied."),
        Err(ToolError::Cancelled) => Err("Shell command cancelled."),
        Err(ToolError::Timeout(_)) => Err("Shell command timed out."),
        Err(_) => Err("Could not run the shell command."),
    }
}
