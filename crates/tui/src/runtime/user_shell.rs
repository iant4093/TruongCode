//! One-shot user commands shared by both interfaces. No messages or model calls.
use crate::worktrees::WorkspaceDirectory;
use opencode_core::agent::AgentRunner;
use opencode_core::{AgentMode, ToolContext, ToolError, ToolOutput};
use opencode_integrations::{config::LoadedConfig, env_secrets::EnvSecretStore};
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use serde::Serialize;
use serde_json::json;
use std::{future::Future, pin::Pin, sync::Arc};
use uuid::Uuid;

use crate::tui::markdown::sanitize;

/// A transient, plain-text command result. Never return raw tool errors,
/// which could include the full command or permission target.
#[derive(Debug, Serialize)]
pub struct ShellResult {
    pub success: bool,
    pub output: String,
}

const STALE: &str =
    "The chat, folder, agent or permissions changed. Reload before running a command.";

/// Held by the caller while the shell is waiting for permission. Keep both
/// directory handles alive so matching path spellings cannot replace them.
pub struct ShellAccess {
    repo: SqliteRepository,
    owner: SessionRecord,
    agent: Option<String>,
    loaded: LoadedConfig,
    root: WorkspaceDirectory,
    folder: WorkspaceDirectory,
    saved_directory: Option<String>,
}

impl ShellAccess {
    /// Re-evaluate authority without asking for permission or running tools.
    pub fn current(&self) -> bool {
        let owner = &self.owner;
        let id = owner.id;
        self.root.is_current()
            && self.folder.is_current()
            && super::aside::settings_current(&self.loaded)
            && self.repo.get_session(id).is_ok_and(|row| row.is_some_and(|row|
                row.parent_id.is_none()
                    && row.created_at == owner.created_at
                    && row.workspace_path == owner.workspace_path
                    && row.mode == AgentMode::Build
                    && row.model_id == owner.model_id))
            && self.repo.get_session_agent(id).is_ok_and(|value| value == self.agent)
            && self.repo.session_directory(id, &owner.workspace_path)
                .is_ok_and(|value| value == self.saved_directory)
            && self.repo.unarchived_session_owners(&[id], false).is_ok_and(|rows|
                rows == [(id, owner.workspace_path.clone(), owner.created_at)])
            // Reading configuration or waiting on SQLite may have let a
            // same-name replacement slip in after the first check.
            && self.root.is_current()
            && self.folder.is_current()
    }
}

/// A single command and the proof checked again by the permission UI.
pub struct PreparedShell {
    pub access: Arc<ShellAccess>,
    pub execute: Pin<Box<dyn Future<Output = Result<ShellResult, &'static str>> + Send>>,
}

impl super::Runtime {
    /// The caller must reserve the idle session until this future completes.
    /// Use the active primary agent's filtered tool registry and requester.
    pub fn prepare_user_shell(
        &self,
        runner: &AgentRunner,
        owner: &SessionRecord,
        agent: Option<&str>,
        command: String,
    ) -> Result<PreparedShell, &'static str> {
        let session = owner.id;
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
            || owner.parent_id.is_some()
            || owner.mode != AgentMode::Build
            || owner.workspace_path != self.workspace_key
            || agent.is_some_and(|name| self.custom_primary_agent(name).is_none())
        {
            return Err("Reopen a Build session in this workspace to run a shell command.");
        }
        let tool = config
            .tools
            .iter()
            .find(|tool| tool.name() == "bash")
            .cloned()
            .ok_or("The active agent does not expose the shell tool.")?;
        let root = WorkspaceDirectory::open(&config.workspace_root).map_err(|_| STALE)?;
        let saved_directory = self
            .repository
            .session_directory(session, &self.workspace_key)
            .map_err(|_| STALE)?;
        let working_dir = super::cd::current(
            &self.repository,
            session,
            &config.workspace_root,
            &config.working_dir,
        )
        .map_err(|_| "The session directory is unavailable. Reset it before running a command.")?;
        // cd::current re-reads the persisted selection. Bind its resolved
        // folder to the earlier value even if two rapid changes race us.
        let selected = match saved_directory.as_deref() {
            None => config.working_dir.clone(),
            Some(".") => config.workspace_root.clone(),
            Some(relative) => config.workspace_root.join(relative),
        };
        if selected != working_dir {
            return Err(STALE);
        }
        let access = Arc::new(ShellAccess {
            repo: self.repository.clone(),
            owner: owner.clone(),
            agent: agent.map(str::to_owned),
            loaded: self.loaded.clone(),
            root,
            folder: WorkspaceDirectory::open(&working_dir).map_err(|_| STALE)?,
            saved_directory,
        });
        if !access.current() {
            return Err(STALE);
        }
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
        let check = access.clone();
        let execute = Box::pin(async move {
            let tracker = ctx.file_tracker.clone();
            let execute = opencode_tools::bash::with_checked_foreground_launch(
                tool.execute(json!({"command": command}), &ctx),
                move || check.current(),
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
        });
        Ok(PreparedShell { access, execute })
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
