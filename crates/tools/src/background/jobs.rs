//! Session-scoped background shell inventory and explicit multi-shell stops.
use std::sync::Arc;
use std::time::Duration;

use opencode_core::background_shells::{
    command_preview, BackgroundShells, KillReason, ShellEntry, ShellStatus, MAX_SHELLS_PER_SESSION,
};
use opencode_core::{PermissionAction, ToolContext, ToolError, ToolOutput};
use serde_json::json;

use super::{
    add_metadata, elapsed_ms, lookup_shell, validate_shell_id, BashKillArgs, KILL_WAIT_MS,
};

/// At most 32 rows, each with at most 120 Unicode scalars of command text.
/// Redact before shortening so a truncated secret never reaches the model.
fn summary(entries: &[Arc<ShellEntry>], requested: Option<&[bool]>) -> ToolOutput {
    let now = opencode_core::now_millis();
    let mut rows = Vec::with_capacity(entries.len());
    let mut lines = Vec::with_capacity(entries.len() + 1);
    for (index, entry) in entries.iter().enumerate() {
        let done = entry.completion();
        let status = done.map_or(ShellStatus::Running, |result| result.status);
        let elapsed = elapsed_ms(
            entry.started_at(),
            done.map_or(now, |result| result.completed_at),
        );
        let command = command_preview(
            &entry
                .redact_text(entry.command())
                .replace(char::is_control, " "),
            120,
        );
        let code = done.and_then(|result| result.exit_code);
        let exit = code.map_or_else(String::new, |code| format!(" (exit {code})"));
        let mut row = json!({
            "shell_id": entry.id(), "status": status.as_str(), "duration_ms": elapsed,
            "exit_code": code, "signal": done.and_then(|result|result.signal),
            "command_preview": command, "pid": entry.pid(),
        });
        let mut disposition = "";
        if let Some(requested) = requested {
            row["kill_requested"] = json!(requested[index]);
            disposition = if done.is_none() {
                " (stop pending)"
            } else if requested[index] {
                ""
            } else {
                " (no new stop needed)"
            };
            if done.is_some() {
                entry.claim_notice();
            }
        }
        lines.push(format!(
            "{} {}{exit}{disposition} · {elapsed} ms · {command}",
            entry.id(),
            status.as_str()
        ));
        rows.push(row);
    }
    if rows.is_empty() {
        lines.push("No running or unreported background shells in this session.".to_owned());
    } else {
        lines.push("Use bash_output with an individual shell ID to inspect its output.".to_owned());
    }
    add_metadata(
        ToolOutput::text(lines.join("\n")),
        json!({"count":rows.len(), "shells":rows}),
    )
}

async fn authorize(ctx: &ToolContext, tool: &str, id: &str) -> Result<(), ToolError> {
    tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
        result = ctx.check_permission(PermissionAction::Shell, format!("{tool} {id}")) => result,
    }
}

pub(super) async fn inventory(ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
    authorize(ctx, "bash_output", "list").await?;
    let entries: Vec<_> = BackgroundShells::global()
        .list(ctx.session_id)
        .into_iter()
        .filter(|entry| entry.workspace_root() == ctx.workspace_root && !entry.notice_claimed())
        .collect();
    // A generic inventory grant cannot override a deny for a concrete ID.
    for entry in &entries {
        authorize(ctx, "bash_output", entry.id()).await?;
    }
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    Ok(summary(&entries, None))
}

pub(super) async fn kill_batch(
    ctx: &ToolContext,
    args: BashKillArgs,
) -> Result<ToolOutput, ToolError> {
    if args.additional_shell_ids.len() >= MAX_SHELLS_PER_SESSION {
        return Err(ToolError::InvalidInput(format!(
            "Select at most {MAX_SHELLS_PER_SESSION} shell IDs"
        )));
    }
    let mut ids = Vec::new();
    for id in std::iter::once(args.shell_id).chain(args.additional_shell_ids) {
        validate_shell_id(&id)?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    for id in &ids {
        authorize(ctx, "bash_kill", id).await?;
    }
    let entries: Vec<_> = ids
        .iter()
        .map(|id| lookup_shell(ctx, id))
        .collect::<Result<_, _>>()?;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    // Signal the whole selection before waiting, with one shared time budget.
    let requested: Vec<_> = entries
        .iter()
        .map(|entry| entry.request_kill(KillReason::Killed))
        .collect();
    let finished = async {
        for entry in &entries {
            entry.wait_for_completion().await;
        }
    };
    tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
        _ = tokio::time::timeout(Duration::from_millis(KILL_WAIT_MS),finished) => Ok(summary(&entries,Some(&requested))),
    }
}
