//! Reviewed management of named checkouts. Paths and Git diagnostics stay
//! in the host. The provider only sees individually approved metadata.
use super::{clean, refused, AppRuntime, Origin, ToolContext, ToolError, ToolOutput};
use crate::worktrees::{review_managed_worktrees, review_worktree_create, ManagedWorktree};
use opencode_core::{PermissionAction, PermissionEffect};
use std::sync::Arc;

fn unavailable() -> ToolError {
    refused("The managed checkout could not be verified. Check Worktrees before retrying.")
}

fn safe(origin: &Origin, value: &str) -> bool {
    clean(value, 4096, false) && origin.runtime.can_forward_verbatim(value)
}

fn allowed(origin: &Origin, action: PermissionAction, target: &str) -> bool {
    origin.runtime.permission_engine.evaluate(action, target) != PermissionEffect::Deny
}

fn can_inspect(origin: &Origin) -> bool {
    allowed(origin, PermissionAction::Read, ".git/worktrees")
        && allowed(origin, PermissionAction::Shell, "git worktree list")
}

fn can_create(origin: &Origin, name: &str, dest: &str) -> bool {
    can_inspect(origin)
        && allowed(origin, PermissionAction::Edit, dest)
        && allowed(
            origin,
            PermissionAction::Edit,
            &format!(".git/worktrees/{name}"),
        )
        && allowed(
            origin,
            PermissionAction::Edit,
            &format!(".git/refs/heads/truongcode/{name}"),
        )
        && allowed(
            origin,
            PermissionAction::Shell,
            &format!("git worktree add {name}"),
        )
}

fn row(item: &ManagedWorktree) -> String {
    format!(
        "{} · {} · {}{}{}",
        item.name,
        item.branch,
        item.head,
        if item.is_current { " · current" } else { "" },
        if item.locked { " · locked" } else { "" }
    )
}

pub(super) async fn list(
    app: &AppRuntime,
    origin: &Origin,
    ctx: &ToolContext,
) -> Result<ToolOutput, ToolError> {
    if !can_inspect(origin) || ctx.cancel.is_cancelled() {
        return Err(unavailable());
    }
    let workspace = origin.runtime.workspace_root.clone();
    let data = origin.runtime.loaded.paths.data_dir.clone();
    let review = tokio::task::spawn_blocking(move || review_managed_worktrees(&workspace, &data))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    if !safe(origin, review.repo_root()) {
        return Err(unavailable());
    }
    let mut entries = Vec::new();
    for item in review.entries() {
        if ![&item.name, &item.branch, &item.head]
            .iter()
            .all(|value| safe(origin, value))
        {
            return Err(unavailable());
        }
        entries.push(row(item));
    }
    if entries.is_empty() {
        entries.push("No managed worktrees found.".to_owned());
    }
    if review.truncated() {
        entries.push("Additional worktrees omitted.".to_owned());
    }
    let result = entries.join("\n");
    let details=format!("List managed worktrees in {}\nShare these names, branches, commits and status with the agent once?\n{result}", review.repo_root());
    {
        let state = app.inner.lock().await;
        if !origin.current(&state) || ctx.cancel.is_cancelled() {
            return Err(unavailable());
        }
    }
    origin
        .approve(ctx, "worktree_list", details.clone())
        .await?;
    tokio::task::spawn_blocking(move || review.recheck())
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    let state = app.inner.lock().await;
    if !origin.current(&state)
        || ctx.cancel.is_cancelled()
        || !can_inspect(origin)
        || !origin.runtime.can_forward_verbatim(&details)
        || !origin.runtime.can_forward_verbatim(&result)
    {
        return Err(unavailable());
    }
    Ok(ToolOutput::text(result))
}

pub(super) async fn create(
    app: &AppRuntime,
    origin: Origin,
    ctx: &ToolContext,
    name: String,
) -> Result<ToolOutput, ToolError> {
    if !can_inspect(&origin) || ctx.cancel.is_cancelled() {
        return Err(unavailable());
    }
    let workspace = origin.runtime.workspace_root.clone();
    let data = origin.runtime.loaded.paths.data_dir.clone();
    let review =
        tokio::task::spawn_blocking(move || review_worktree_create(&workspace, &data, &name))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
    let name = review.name().to_owned();
    let dest = review.destination().to_owned();
    if ![
        review.repo_root(),
        review.name(),
        review.destination(),
        review.branch(),
        review.head(),
    ]
    .into_iter()
    .all(|value| safe(&origin, value))
        || !can_create(&origin, &name, &dest)
    {
        return Err(unavailable());
    }
    let details=format!(
        "Create managed worktree {name}\nRepository {}\nBranch {}\nDestination {dest}\nCommit {}\nOnly committed files will be checked out. This chat stays here. No startup script will run.",
        review.repo_root(),review.branch(),review.head()
    );
    {
        let state = app.inner.lock().await;
        if !origin.current(&state) || ctx.cancel.is_cancelled() {
            return Err(unavailable());
        }
    }
    origin
        .approve(ctx, &format!("worktree_create/{name}"), details.clone())
        .await?;
    let state = Arc::clone(&app.inner);
    let cancel = ctx.cancel.clone();
    let runtime = origin.runtime.clone();
    let created = tokio::task::spawn_blocking(move || {
        review.create(|| {
            let state = state.blocking_lock();
            !cancel.is_cancelled()
                && origin.current(&state)
                && can_create(&origin, &name, &dest)
                && origin.runtime.can_forward_verbatim(&details)
        })
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    let result = format!(
        "Created managed worktree {}. This chat has not moved.",
        row(&created)
    );
    if !runtime.can_forward_verbatim(&result) {
        return Ok(ToolOutput::text(
            "Created a managed worktree. Details are available in Worktrees.",
        ));
    }
    Ok(ToolOutput::text(result))
}
