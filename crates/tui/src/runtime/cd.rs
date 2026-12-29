//! Local session navigation. The runner captures one directory per step, so
//! even concurrent calls made alongside cd retain their original location.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::user_shell::{DirectoryAccess, PreparedDirectory};
use async_trait::async_trait;
use opencode_core::{
    normalize_path, PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
};
use opencode_storage::repository::{SessionRecord, SqliteRepository};
use opencode_tools::{
    path_guard::{guard_workspace_path, DenyFilter, GuardedPath},
    read::instructions,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) fn tool(repo: SqliteRepository) -> Arc<dyn Tool> {
    Arc::new(ChangeDirectory(repo))
}

fn unavailable() -> ToolError {
    ToolError::InvalidInput("Session directory is unavailable or has changed. Use cd with path null to reset to the workspace root.".into())
}

/// Revalidate the stored physical target, not the alias originally used to
/// reach it. Never silently redirect a relative edit to a different folder.
pub(crate) fn current(
    repo: &SqliteRepository,
    session: Uuid,
    workspace: &Path,
    default: &Path,
) -> Result<PathBuf, ToolError> {
    let stored = repo
        .session_directory(session, &normalize_path(workspace))
        .map_err(|_| ToolError::Other("Could not load session directory.".into()))?;
    let directory = match stored {
        None if default == workspace => return Ok(workspace.to_owned()),
        None => default.to_owned(),
        Some(s) if s == "." => return Ok(workspace.to_owned()),
        Some(s)
            if !s.is_empty()
                && Path::new(&s)
                    .components()
                    .all(|c| matches!(c, Component::Normal(_))) =>
        {
            workspace.join(s)
        }
        Some(_) => return Err(unavailable()),
    };
    let actual = super::canonicalize_workspace(&directory).map_err(|_| unavailable())?;
    if !actual.starts_with(workspace) || directory != actual || !actual.is_dir() {
        return Err(unavailable());
    }
    Ok(actual)
}

struct ChangeDirectory(SqliteRepository);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    // Missing is an error; explicit null resets the session to its root.
    path: Value,
}

#[async_trait]
impl Tool for ChangeDirectory {
    fn name(&self) -> &str {
        "cd"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(self.name(),
            "Change this session's working directory inside the workspace from the next step. Paths in the same step still use the previous directory. Directory instructions are included when permitted. Pass null to reset to the workspace root.",
            json!({
                "type":"object",
                "properties":{"path":{"type":["string","null"],"description":"Absolute or relative directory inside the workspace, or null to reset."}},
                "required":["path"],
                "additionalProperties":false
            }))
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Read)
    }

    // Only the session's navigation state changes. No workspace writes,
    // shell invocation or process-wide current directory changes.
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        change_directory(&self.0, args, ctx).await
    }
}

impl super::Runtime {
    /// Resolve a displayed chat's saved folder for a new interactive shell.
    /// The caller verifies the displayed owner. A blank or reset directory
    /// means this workspace. A stale or redirected one fails closed.
    pub fn session_working_directory(&self, session: Uuid) -> Result<PathBuf, ToolError> {
        current(
            &self.repository,
            session,
            &self.workspace_root,
            &self.workspace_root,
        )
    }

    /// Prepare a local, user-requested directory change with the current
    /// agent's tools and permission policy. The caller reserves an idle
    /// primary session until the returned future completes.
    pub fn prepare_directory_change(
        &self,
        runner: &opencode_core::agent::AgentRunner,
        owner: &SessionRecord,
        agent: Option<&str>,
        path: Option<String>,
    ) -> Result<PreparedDirectory, &'static str> {
        let session = owner.id;
        let config = runner.config();
        if !config.tools.iter().any(|t| t.name() == "cd") {
            return Err("The active agent does not expose the cd tool.");
        }
        let recovery = path.as_ref().is_none_or(|p| Path::new(p).is_absolute());
        let (source, working_dir) = self.local_access(
            runner,
            owner,
            agent,
            recovery,
            "The current directory is unavailable. Use /cd --reset.",
        )?;
        let ctx = ToolContext {
            session_id: session,
            message_id: Uuid::new_v4(),
            call_id: format!("local-{}", Uuid::new_v4()),
            workspace_root: config.workspace_root.clone(),
            working_dir,
            agent_mode: runner.mode(),
            cancel: config.cancel.child_token(),
            file_tracker: config.file_tracker.clone(),
            snapshots: config.snapshots.clone(),
            lsp_client: config.lsp_client.clone(),
            permission_requester: config.permission_requester.clone(),
            events: config.events.clone(),
        };
        // Pin before the first permission wait, including for aliases.
        // Only directory identity is inspected. Reading the folder still
        // requires the normal logical and canonical permission checks.
        let pending = path
            .as_deref()
            .or_else(|| ctx.workspace_root.to_str())
            .ok_or_else(unavailable)
            .and_then(|input| ReviewedDirectory::pin_manual(&ctx, input))
            .map(|target| {
                Arc::new(DirectoryAccess {
                    source,
                    ctx,
                    target,
                })
            });
        let access = pending.as_ref().ok().cloned();
        let execute = Box::pin(async move {
            let proof = pending?;
            let interrupted = || {
                if proof.ctx.cancel.is_cancelled() {
                    ToolError::Cancelled
                } else {
                    unavailable()
                }
            };
            if !proof.current() {
                return Err(interrupted());
            }
            let reviewed = tokio::select! {
                biased;
                _ = proof.ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                result = ReviewedDirectory::review(&proof.ctx, &proof.target.input) => result?,
            };
            if reviewed != proof.target || !proof.save()? {
                return Err(interrupted());
            }
            Ok(normalize_path(&reviewed.target))
        });
        Ok(PreparedDirectory { access, execute })
    }
}

async fn change_directory(
    repo: &SqliteRepository,
    args: Value,
    ctx: &ToolContext,
) -> Result<ToolOutput, ToolError> {
    if !args.is_object() {
        return Err(ToolError::InvalidArguments(
            "Expected an object containing path".into(),
        ));
    }
    let args: Args =
        serde_json::from_value(args).map_err(|e| ToolError::InvalidArguments(e.to_string()))?;
    let input = match &args.path {
        Value::Null => ctx.workspace_root.to_str().ok_or_else(unavailable)?,
        Value::String(path) if !path.trim().is_empty() && !path.contains(char::is_control) => path,
        _ => {
            return Err(ToolError::InvalidArguments(
                "path must be a non-empty directory string or null".into(),
            ))
        }
    };
    let reviewed = ReviewedDirectory::review(ctx, input).await?;
    let workspace = normalize_path(&ctx.workspace_root);
    let relative = reviewed.relative();
    let destination = normalize_path(&reviewed.target);
    let mut output = ToolOutput::text(format!(
        "Working directory from the next step: {destination}"
    ));
    // Walk the reviewed spelling, while the saved cwd and the displayed
    // destination stay canonical.
    let logical = reviewed.current_logical(ctx)?;
    let logical = logical.to_str().ok_or_else(unavailable)?;
    output.metadata = json!({"path":logical,"total_entries":0});
    instructions::attach_from_workspace(ctx, &mut output, |_| true).await?;
    output.metadata = json!({"cwd":destination});
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    reviewed.recheck(ctx)?;
    let saved = repo.set_session_directory(ctx.session_id, ctx.message_id, &workspace, relative);
    if !saved.map_err(|_| ToolError::Other("Could not save session directory.".into()))? {
        return Err(ToolError::InvalidInput(
            "Only one cd per current session step is allowed.".into(),
        ));
    }
    Ok(output)
}

/// A directory checked under the requesting session's read policy. Recheck
/// after any subsequent user interaction and before saving the relative path.
#[derive(PartialEq, Eq)]
pub struct ReviewedDirectory {
    pin: crate::worktrees::WorkspaceDirectory,
    input: String,
    target: PathBuf,
    relative: String,
}

impl ReviewedDirectory {
    fn resolve(
        ctx: &ToolContext,
        input: &str,
    ) -> Result<(GuardedPath, PathBuf, String), ToolError> {
        if input.trim().is_empty() || input.contains(char::is_control) {
            return Err(unavailable());
        }
        let guarded = guard_workspace_path(ctx, input)?;
        let target = super::strip_verbatim_prefix(guarded.canonical.clone());
        let relative = target
            .strip_prefix(&ctx.workspace_root)
            .map_err(|_| unavailable())?;
        let relative = if relative.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            let raw = relative.to_str().ok_or_else(unavailable)?;
            if raw.contains(char::is_control) || (cfg!(unix) && raw.contains('\\')) {
                return Err(unavailable());
            }
            normalize_path(relative)
        };
        Ok((guarded, target, relative))
    }

    fn pin_manual(ctx: &ToolContext, input: &str) -> Result<Self, ToolError> {
        let (guarded, target, relative) = Self::resolve(ctx, input)?;
        if DenyFilter::new(ctx, PermissionAction::Read)?.blocked(&guarded) {
            return Err(ToolError::PermissionDenied {
                action: PermissionAction::Read,
                target: normalize_path(&guarded.logical),
            });
        }
        Self::pin(input, target, relative)
    }

    pub async fn review(ctx: &ToolContext, input: &str) -> Result<Self, ToolError> {
        let (guarded, target, relative) = Self::resolve(ctx, input)?;
        let destination = normalize_path(&target);
        let logical = normalize_path(&guarded.logical);
        guarded
            .check_permission(ctx, PermissionAction::Read)
            .await?;
        if destination != logical {
            ctx.check_permission(PermissionAction::Read, destination.clone())
                .await?;
        }
        Self::pin(input, target, relative)
    }

    fn pin(input: &str, target: PathBuf, relative: String) -> Result<Self, ToolError> {
        if !target.is_dir() {
            return Err(ToolError::InvalidInput(
                "cd requires an existing directory.".into(),
            ));
        }
        let pin = crate::worktrees::WorkspaceDirectory::open(&target).map_err(|_| unavailable())?;
        Ok(Self {
            pin,
            input: input.to_owned(),
            target,
            relative,
        })
    }

    pub fn relative(&self) -> &str {
        &self.relative
    }

    pub(super) fn manual_current(
        &self,
        ctx: &ToolContext,
        policy: opencode_core::permission::engine::PermissionEngine,
        guard: &super::aside::Guard,
    ) -> bool {
        let Ok(guarded) = guard_workspace_path(ctx, &self.input) else {
            return false;
        };
        let Ok(denials) = DenyFilter::for_workspace(
            Arc::new(policy),
            PermissionAction::Read,
            &ctx.workspace_root,
        ) else {
            return false;
        };
        !denials.blocked(&guarded)
            && guard.safe(&self.input)
            && guard.safe(&normalize_path(&guarded.logical))
            && guard.safe(&normalize_path(&guarded.canonical))
            && super::strip_verbatim_prefix(guarded.canonical) == self.target
            && self.pin.is_current()
    }

    fn current_logical(&self, ctx: &ToolContext) -> Result<PathBuf, ToolError> {
        let path = guard_workspace_path(ctx, &self.input)?;
        if DenyFilter::new(ctx, PermissionAction::Read)?.blocked(&path)
            || super::strip_verbatim_prefix(path.canonical) != self.target
            || !self.pin.is_current()
        {
            return Err(unavailable());
        }
        Ok(path.logical)
    }

    pub fn recheck(&self, ctx: &ToolContext) -> Result<(), ToolError> {
        self.current_logical(ctx).map(drop)
    }
}
