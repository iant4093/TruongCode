//! Move one reviewed idle family to a named checkout. This does not
//! construct a destination runtime, open a chat or execute its settings.
use super::{
    clean, primary, refused,
    worktrees::{allowed, can_inspect},
    AgentEvent, AppRuntime, BackgroundShells, Inner, Origin, PermissionAction, Runtime,
    ToolContext, ToolError, ToolOutput,
};
use crate::worktrees::{review_worktree_move, ReviewedWorktreeMove};
use opencode_core::background_shells::ShellEntry;
use opencode_storage::repository::SessionMoveReview;
use std::{path::Path, sync::Arc};
use uuid::Uuid;

const CHILD_LIMIT: usize = 16;
const WARNING: &str = "Messages and models stay with these chats. Their old undo, redo, working directories, effort overrides, worker names and completed shell logs will be cleared. No files will move. Your open chat stays here.";

fn unavailable() -> ToolError {
    refused("Choose another idle, unopened primary chat here and an available managed worktree. Review them again or use Move session manually.")
}

fn single_line(value: &str, max: usize) -> bool {
    value.trim() == value
        && clean(value, max, false)
        && !value
            .chars()
            .any(|c| matches!(c, '\u{200c}' | '\u{200d}' | '\u{2060}'..='\u{206f}'))
}

fn title(text: &str) -> Result<&str, ToolError> {
    if text.is_empty() {
        Ok("(untitled)")
    } else if single_line(text, super::super::SESSION_TITLE_MAX_CHARS) {
        Ok(text)
    } else {
        Err(unavailable())
    }
}

fn can_move(origin: &Origin, target: &ReviewedWorktreeMove) -> bool {
    can_inspect(origin)
        && allowed(
            origin,
            PermissionAction::Read,
            &format!(".git/worktrees/{}", target.entry().name),
        )
        && allowed(origin, PermissionAction::Read, target.destination())
        && allowed(origin, PermissionAction::Edit, target.destination())
}

fn preview(
    origin: &Origin,
    family: &SessionMoveReview,
    target: &ReviewedWorktreeMove,
) -> Result<String, ToolError> {
    let entry = target.entry();
    if ![
        &origin.runtime.workspace_key,
        target.repo_root(),
        target.destination(),
        &entry.name,
        &entry.branch,
        &entry.head,
    ]
    .into_iter()
    .all(|text| single_line(text, 4096))
    {
        return Err(unavailable());
    }
    let root = family.root();
    let mut text = format!(
        "Move chat {}\nTitle {}\nRequested by {}\nWorktree {}\nRepository {}\nBranch {}\nDestination {}\nCommit {}\nChild chats {}",
        root.id,
        title(&root.title)?,
        origin.id,
        entry.name,
        target.repo_root(),
        entry.branch,
        target.destination(),
        entry.head,
        family.sessions().skip(1).count()
    );
    for child in family.sessions().skip(1) {
        text.push_str(&format!("\nChild {} · {}", child.id, title(&child.title)?));
    }
    text.push_str(&format!(
        "\nUndo snapshots {}\n{WARNING}",
        family.snapshot_count()
    ));
    Ok(text)
}

// Hold the exact ordered set of finished jobs the warning describes.
// A newly completed job after the prompt invalidates the review as well.
fn jobs(family: &SessionMoveReview) -> Vec<Arc<ShellEntry>> {
    family
        .sessions()
        .flat_map(|row| BackgroundShells::global().list(row.id))
        .collect()
}

fn idle(state: &Inner, family: &SessionMoveReview, reviewed: &[Arc<ShellEntry>]) -> bool {
    let shells = BackgroundShells::global();
    let current = jobs(family);
    state.check_worktree_removal().is_ok()
        && current.len() == reviewed.len()
        && current
            .iter()
            .zip(reviewed)
            .all(|(job, old)| Arc::ptr_eq(job, old) && !job.status().is_running())
        && family.sessions().all(|row| {
            let id = row.id;
            !state.session_turn_busy(id)
                && !state.auto_scheduled.contains(&id)
                && !state.auto_resumed.contains(&id)
                && !state
                    .pending_handoffs
                    .iter()
                    .any(|(target, call)| *target == id && call.strong_count() != 0)
                && state
                    .session
                    .as_ref()
                    .is_none_or(|displayed| displayed.id != id)
                && !state
                    .running
                    .values()
                    .any(|turn| turn.command_parent == Some(id))
                && state
                    .user_shell
                    .as_ref()
                    .is_none_or(|(_, runner)| runner.config().session_id != id)
                && shells.pending_notice_count(id) == 0
        })
}

fn display(state: &Inner, origin: &Origin) -> Result<Arc<Runtime>, ToolError> {
    state
        .runtime
        .as_ref()
        .filter(|runtime| {
            runtime.loaded.paths.data_dir == origin.runtime.loaded.paths.data_dir
                && runtime.workspace_key == origin.runtime.workspace_key
        })
        .cloned()
        .ok_or_else(unavailable)
}

pub(super) async fn execute(
    app: &AppRuntime,
    origin: Origin,
    ctx: &ToolContext,
    id: Uuid,
    name: String,
) -> Result<ToolOutput, ToolError> {
    if id == origin.id || !can_inspect(&origin) || ctx.cancel.is_cancelled() {
        return Err(unavailable());
    }
    let active = {
        let state = app.inner.lock().await;
        display(&state, &origin)?
    };
    let runtime = origin.runtime.clone();
    let (family, target) = tokio::task::spawn_blocking(move || {
        let row = primary(&runtime, id)?;
        let family = runtime
            .repository
            .review_session_move(id)
            .map_err(|_| unavailable())?;
        if family.root() != &row
            || !family.is_independent()
            || family.sessions().skip(1).count() > CHILD_LIMIT
        {
            return Err(unavailable());
        }
        let target = review_worktree_move(
            &runtime.workspace_root,
            &runtime.loaded.paths.data_dir,
            &name,
        )
        .map_err(|_| unavailable())?;
        Ok((family, target))
    })
    .await
    .map_err(|_| unavailable())??;
    let details = preview(&origin, &family, &target)?;
    let reviewed_jobs = jobs(&family);
    let key = format!("move/{id}/{}", target.entry().name);
    {
        let state = app.inner.lock().await;
        if !origin.current(&state)
            || !Arc::ptr_eq(&active, &display(&state, &origin)?)
            || ctx.cancel.is_cancelled()
            || !can_move(&origin, &target)
            || !idle(&state, &family, &reviewed_jobs)
        {
            return Err(unavailable());
        }
    }
    origin.approve(ctx, &key, details.clone()).await?;
    let inner = app.inner.clone();
    let cancel = ctx.cancel.clone();
    tokio::task::spawn_blocking(move || {
        let _checkout = BackgroundShells::global()
            .claim_workdir(Path::new(target.destination()))
            .ok_or_else(unavailable)?;
        target.recheck().map_err(|_| unavailable())?;
        let state = inner.blocking_lock();
        if !origin.current(&state)
            || !Arc::ptr_eq(&active, &display(&state, &origin)?)
            || cancel.is_cancelled()
            || !can_move(&origin, &target)
            || !idle(&state, &family, &reviewed_jobs)
            || !origin.runtime.can_forward_verbatim(&format!(
                "Workspace {}\n{details}",
                origin.runtime.workspace_key
            ))
        {
            return Err(unavailable());
        }
        let moved = origin
            .runtime
            .repository
            .move_session_if_allowed(origin.id, &family, target.destination(), || {
                target.is_current()
                    && idle(&state, &family, &reviewed_jobs)
                    && origin.live(&state)
                    && !cancel.is_cancelled()
            })
            .map_err(|_| unavailable())?;
        if !moved.changed {
            return Err(unavailable());
        }
        // This path never stops a job. The same guard that blocks starts
        // keeps the old finished logs and redo branches local until purged.
        for moved_id in moved.moved_session_ids {
            BackgroundShells::global().remove_finished(moved_id);
            active
                .snapshot_history
                .clear_session(&active.snapshot_manager, moved_id);
            origin
                .runtime
                .snapshot_history
                .clear_session(&origin.runtime.snapshot_manager, moved_id);
        }
        drop(state);
        origin.runtime.events.publish(AgentEvent::SessionUpdated {
            session_id: id,
            title: None,
            updated_at: moved.session.updated_at,
        });
        Ok(ToolOutput::text(format!(
            "Moved chat {id} and its reviewed children. No files were moved."
        )))
    })
    .await
    .map_err(|_| unavailable())?
}
