//! One-shot user commands shared by both interfaces. No messages or model calls.
use super::{aside::Guard, cd::ReviewedDirectory};
use crate::worktrees::WorkspaceDirectory;
use opencode_core::agent::AgentRunner;
use opencode_core::{
    permission::engine::{PermissionEngine, PermissionMode},
    EventBus, PermissionAction, PermissionEffect,
};
use opencode_core::{AgentMode, ToolContext, ToolError, ToolOutput};
use opencode_integrations::{config::LoadedConfig, env_secrets::EnvSecretStore};
use opencode_storage::repository::ApprovalRecord;
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use serde::Serialize;
use serde_json::json;
use std::path::PathBuf;
use std::{future::Future, pin::Pin, sync::Arc};
use uuid::Uuid;
use zeroize::Zeroizing;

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

/// Shared by one-shot shell and directory commands. Keep both
/// directory handles alive so matching path spellings cannot replace them.
pub struct ShellAccess {
    repo: SqliteRepository,
    owner: SessionRecord,
    agent: Option<String>,
    loaded: LoadedConfig,
    root: WorkspaceDirectory,
    folder: WorkspaceDirectory,
    saved_directory: Option<String>,
    events: EventBus,
    mode: PermissionMode,
    command: Option<CommandReview>,
}

struct CommandReview {
    target: Zeroizing<String>,
    automatic: bool,
}

impl ShellAccess {
    pub(super) fn root_identity(&self) -> (u64, u64) {
        self.root.identity()
    }

    pub(super) fn locations_current(&self) -> bool {
        self.root.is_current() && self.folder.is_current()
    }

    fn files_current(&self) -> bool {
        self.locations_current()
            && super::aside::settings_current(&self.loaded)
            && self.locations_current()
    }

    // A long-lived client does not necessarily have a denial just saved
    // by another one. This engine can veto but never authorize anything.
    // It has no persistence hooks: safe even under the directory transaction.
    pub(super) fn policy(&self, rules: &[ApprovalRecord]) -> Option<PermissionEngine> {
        let ordered = self
            .loaded
            .config
            .permissions
            .iter()
            .cloned()
            .chain(rules.iter().map(ApprovalRecord::to_rule));
        PermissionEngine::new(self.events.clone(), ordered, self.mode).ok()
    }

    pub(super) fn protected(&self) -> Option<Guard> {
        let paths = &self.loaded.paths;
        Guard::snapshot(
            &self.loaded,
            &paths.workspace_root,
            &EnvSecretStore::from_paths(paths),
        )
        .ok()
    }

    pub(super) fn approvals(&self) -> Option<Vec<ApprovalRecord>> {
        self.repo.list_approvals(&self.owner.workspace_path).ok()
    }

    fn command_current(&self, cmd: &CommandReview) -> bool {
        let Some(rules) = self.approvals() else {
            return false;
        };
        let Some(fresh) = self.policy(&rules) else {
            return false;
        };
        let effect = fresh.evaluate(PermissionAction::Shell, &cmd.target);
        effect != PermissionEffect::Deny
            && (!cmd.automatic || effect == PermissionEffect::Allow)
            && self
                .protected()
                .is_some_and(|guard| guard.safe(&cmd.target))
    }

    /// Re-evaluate authority without asking for permission or running tools.
    pub fn current(&self) -> bool {
        let owner = &self.owner;
        let id = owner.id;
        self.files_current()
            && self.command.as_ref().is_none_or(|cmd|self.command_current(cmd))
            && self.repo.get_session(id).is_ok_and(|row| row.is_some_and(|row|
                row.parent_id.is_none()
                    && row.created_at == owner.created_at
                    && row.workspace_path == owner.workspace_path
                    && row.mode == owner.mode
                    && row.model_id == owner.model_id))
            && self.repo.get_session_agent(id).is_ok_and(|value| value == self.agent)
            && self.repo.session_directory(id, &owner.workspace_path)
                .is_ok_and(|value| value == self.saved_directory)
            && self.repo.unarchived_session_owners(&[id], false).is_ok_and(|rows|
                rows == [(id, owner.workspace_path.clone(), owner.created_at)])
            // Reading configuration or waiting on SQLite may have let a
            // same-name replacement slip in after the first check.
            && self.locations_current()
    }
}

/// The physical source and destination of a single manual navigation.
pub struct DirectoryAccess {
    pub(super) source: ShellAccess,
    pub(super) ctx: ToolContext,
    pub(super) target: ReviewedDirectory,
}

impl DirectoryAccess {
    /// Check the exact session, both folders and permission policy before
    /// the host releases a pending read approval.
    pub fn current(&self) -> bool {
        self.source.current()
            && self
                .source
                .repo
                .list_approvals(&self.source.owner.workspace_path)
                .is_ok_and(|rules| self.target_current(&rules))
    }

    fn target_current(&self, rules: &[ApprovalRecord]) -> bool {
        let Some(policy) = self.source.policy(rules) else {
            return false;
        };
        let Some(guard) = self.source.protected() else {
            return false;
        };
        self.target.manual_current(&self.ctx, policy, &guard) && !self.ctx.cancel.is_cancelled()
    }

    pub(super) fn save(&self) -> Result<bool, ToolError> {
        let source = &self.source;
        source
            .repo
            .set_manual_directory_if_current(
                &source.owner,
                source.agent.as_deref(),
                source.saved_directory.as_deref(),
                self.target.relative(),
                |rules| source.files_current() && self.target_current(rules),
            )
            .map_err(|_| ToolError::Other("Could not save session directory.".into()))
    }
}

/// Keep the proof alongside the pending command. Invalid paths have no
/// permission requests and are reported through the same result channel.
pub struct PreparedDirectory {
    pub access: Option<Arc<DirectoryAccess>>,
    pub execute: Pin<Box<dyn Future<Output = Result<String, ToolError>> + Send>>,
}

/// A single command and the proof checked again by the permission UI.
pub struct PreparedShell {
    pub access: Arc<ShellAccess>,
    pub execute: Pin<Box<dyn Future<Output = Result<ShellResult, &'static str>> + Send>>,
}

fn valid_command(command: &str) -> bool {
    command.len() <= 32_768
        && !command.trim().is_empty()
        && !command.chars().any(char::is_control)
        && !command.contains(['\u{2028}', '\u{2029}'])
}

pub(super) fn shell_context(runner: &AgentRunner, working_dir: PathBuf) -> ToolContext {
    let config = runner.config();
    ToolContext {
        session_id: config.session_id,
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
    }
}

impl super::Runtime {
    pub(super) fn local_access(
        &self,
        runner: &AgentRunner,
        owner: &SessionRecord,
        agent: Option<&str>,
        recovery: bool,
        missing: &'static str,
    ) -> Result<(ShellAccess, PathBuf), &'static str> {
        let session = owner.id;
        let config = runner.config();
        // A profile switch can leave a stale runner with the same model,
        // session and workspace but different tools or a different requester.
        // Check before retaining a draft or preparing any local operation.
        if self.permission_engine.mode() == PermissionMode::Interactive
            && !self.terminal_routes.owns(owner, agent, config)
        {
            return Err(STALE);
        }
        if config.session_id != session
            || config.workspace_root != self.workspace_root
            || runner.is_cancelled()
            || owner.parent_id.is_some()
            || owner.mode != runner.mode()
            || owner.workspace_path != self.workspace_key
            || agent.is_some_and(|name| self.custom_primary_agent(name).is_none())
        {
            return Err(STALE);
        }
        let root = WorkspaceDirectory::open(&config.workspace_root).map_err(|_| STALE)?;
        let saved_directory = self
            .repository
            .session_directory(session, &self.workspace_key)
            .map_err(|_| STALE)?;
        let resolved = super::cd::current(
            &self.repository,
            session,
            &config.workspace_root,
            &config.working_dir,
        );
        let (working_dir, recovered) = match resolved {
            Ok(dir) => (dir, false),
            Err(_) if recovery => (config.workspace_root.clone(), true),
            Err(_) => return Err(missing),
        };
        // cd::current re-reads the persisted selection. Bind its resolved
        // folder to the earlier value even if two rapid changes race us.
        let selected = match saved_directory.as_deref() {
            None => config.working_dir.clone(),
            Some(".") => config.workspace_root.clone(),
            Some(relative) => config.workspace_root.join(relative),
        };
        if !recovered && selected != working_dir {
            return Err(STALE);
        }
        let access = ShellAccess {
            repo: self.repository.clone(),
            owner: owner.clone(),
            agent: agent.map(str::to_owned),
            loaded: self.loaded.clone(),
            root,
            folder: WorkspaceDirectory::open(&working_dir).map_err(|_| STALE)?,
            saved_directory,
            mode: self.permission_engine.mode(),
            events: config.events.clone(),
            command: None,
        };
        if !access.current() {
            return Err(STALE);
        }

        Ok((access, working_dir))
    }

    /// A missing tool is knowable before any command or permission request.
    /// Only keep the typed line if all other local checks still pass.
    pub(crate) fn can_keep_unavailable_shell(
        &self,
        runner: &AgentRunner,
        owner: &SessionRecord,
        agent: Option<&str>,
        command: &str,
    ) -> bool {
        let config = runner.config();
        if runner.mode() != AgentMode::Build
            || config.tools.iter().any(|tool| tool.name() == "bash")
            || !valid_command(command)
        {
            return false;
        }
        let Ok((mut access, directory)) = self.local_access(runner, owner, agent, false, STALE)
        else {
            return false;
        };
        if !access
            .protected()
            .is_some_and(|guard| guard.automatic(command))
        {
            return false;
        }
        let target = Zeroizing::new(opencode_tools::bash::permission_target(
            command,
            (directory != config.workspace_root).then_some(directory.as_path()),
        ));
        if self
            .permission_engine
            .evaluate(PermissionAction::Shell, &target)
            == PermissionEffect::Deny
        {
            return false;
        }
        access.command = Some(CommandReview {
            target,
            automatic: false,
        });
        access.current()
    }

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
        if !valid_command(&command) {
            return Err("Enter one command up to 32 KiB without control characters.");
        }
        let config = runner.config();
        if runner.mode() != AgentMode::Build || owner.mode != AgentMode::Build {
            return Err("Reopen a Build session in this workspace to run a shell command.");
        }
        let tool = config
            .tools
            .iter()
            .find(|tool| tool.name() == "bash")
            .cloned()
            .ok_or("The active agent does not expose the shell tool.")?;
        let (mut access, working_dir) = self.local_access(
            runner,
            owner,
            agent,
            false,
            "The session directory is unavailable. Reset it before running a command.",
        )?;
        // The command becomes the permission target. Require variable names
        // instead of exposing a saved literal in a permission request.
        let secrets = EnvSecretStore::from_paths(&self.loaded.paths)
            .redaction_values(&config.workspace_root)
            .map_err(|_| "Cannot verify the workspace secret store. Command not run.")?;
        let ctx = shell_context(runner, working_dir);
        let dir = opencode_tools::path_guard::guard_workspace_path(&ctx, ".").map_err(|_| STALE)?;
        let target = Zeroizing::new(opencode_tools::bash::permission_target(
            &command,
            (ctx.working_dir != ctx.workspace_root).then_some(dir.logical.as_path()),
        ));
        if !access
            .protected()
            .ok_or("Cannot verify saved credentials. Command not run.")?
            .safe(&target)
        {
            return Err("Use the environment variable instead of typing a saved secret.");
        }
        access.command = Some(CommandReview {
            automatic: self
                .permission_engine
                .evaluate(PermissionAction::Shell, &target)
                == PermissionEffect::Allow,
            target,
        });
        let access = Arc::new(access);
        let history = self.snapshot_history.clone();
        let snapshots = self.snapshot_manager.clone();
        let check = access.clone();
        let execute = Box::pin(async move {
            if !check.current() {
                return Err("Shell permission denied.");
            }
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
            let execute = opencode_tools::bash::with_local_display(execute, secrets, sanitize);
            let result = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
                result = execute => result,
            };
            format_result(result)
        });
        Ok(PreparedShell { access, execute })
    }
}

fn format_result(result: Result<ToolOutput, ToolError>) -> Result<ShellResult, &'static str> {
    match result {
        Ok(output) => {
            let mut lines = output.content.lines();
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
