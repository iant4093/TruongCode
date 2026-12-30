//! Inspect only verified managed checkouts. Git work runs away from the
//! terminal loop. The loop must still own the original foreground turn
//! each time a checkout or a disclosure is about to be committed.
use super::{
    excerpt_host, origin, safe_text, stale, Host, SessionTool, Step, ToolContext, ToolError,
    ToolOutput,
};
use crate::worktrees::{
    review_managed_worktrees, review_worktree_create, validate_worktree_name, WorkspaceDirectory,
    WorktreeAccess,
};
use opencode_core::PermissionAction;
use std::{path::PathBuf, sync::Arc, time::Duration};

#[derive(PartialEq)]
pub(super) struct Scope {
    pub(super) job: u64,
    pub(super) owner_created_at: i64,
    pub(super) root: PathBuf,
    pub(super) data: PathBuf,
    workspace: WorkspaceDirectory,
    storage: WorkspaceDirectory,
}

pub(super) struct Preview {
    create: Option<(String, String)>,
    description: String,
    output: String,
}

fn unavailable() -> ToolError {
    ToolError::InvalidInput(
        "The managed worktree could not be verified. Check /worktrees and try again.".into(),
    )
}

pub(super) fn scope(
    host: &Host,
    ctx: &ToolContext,
    preview: Option<&Preview>,
) -> Result<Scope, ToolError> {
    let (job, owner) = origin(host, ctx)?;
    let runtime = &host.runtime;
    let access = match preview.and_then(|preview| preview.create.as_ref()) {
        Some((name, destination)) => WorktreeAccess::Create { name, destination },
        None => WorktreeAccess::Inspect,
    };
    if host.active_agent.is_some()
        || host.options.auto_approve
        || !access.permitted_in(&runtime.permission_engine, &runtime.workspace_key)
        || runtime
            .repository
            .get_session_agent(owner.id)
            .map_err(|_| stale())?
            .is_some()
        || !safe_text(&runtime.workspace_key, 4096)
    {
        return Err(stale());
    }
    if let Some(preview) = preview {
        let protected =
            excerpt_host::reference_protection(runtime, &host.secret_store).map_err(|_| stale())?;
        for value in [&preview.description, &preview.output] {
            if protected.contains_diff_value(value) || !runtime.can_forward_verbatim(value) {
                return Err(stale());
            }
        }
    }
    let root = &runtime.workspace_root;
    let data = &crate::worktrees::checked_user_directory(&runtime.loaded.paths.data_dir)
        .map_err(|_| unavailable())?;
    Ok(Scope {
        job,
        owner_created_at: owner.created_at,
        root: root.clone(),
        data: data.clone(),
        workspace: WorkspaceDirectory::open(root).map_err(|_| unavailable())?,
        storage: WorkspaceDirectory::open(data).map_err(|_| unavailable())?,
    })
}

pub(super) async fn inspect(
    tool: &SessionTool,
    ctx: &ToolContext,
    preview: Option<Arc<Preview>>,
) -> Result<Scope, ToolError> {
    tool.exchange(ctx, |reply| Step::Worktree(preview, reply))
        .await
}

async fn check(
    tool: &SessionTool,
    ctx: &ToolContext,
    owner: &Scope,
    preview: &Arc<Preview>,
) -> Result<(), ToolError> {
    if inspect(tool, ctx, Some(Arc::clone(preview))).await? != *owner || ctx.cancel.is_cancelled() {
        return Err(stale());
    }
    Ok(())
}

async fn approve(
    tool: &SessionTool,
    ctx: &ToolContext,
    owner: &Scope,
    preview: &Arc<Preview>,
) -> Result<(), ToolError> {
    check(tool, ctx, owner, preview).await?;
    let resource = match &preview.create {
        Some((name, _)) => format!("session://worktree_create/{name}"),
        None => "session://worktree_list".to_owned(),
    };
    ctx.check_permission_with_description(
        PermissionAction::Subagent,
        resource,
        Some(preview.description.clone()),
    )
    .await?;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    Ok(())
}

pub(super) async fn execute(
    tool: &SessionTool,
    ctx: &ToolContext,
    name: Option<String>,
) -> Result<ToolOutput, ToolError> {
    if let Some(name) = name.as_ref() {
        if !safe_text(name, 256) || validate_worktree_name(name).is_err() {
            return Err(ToolError::InvalidArguments(
                "Invalid arguments: use a worktree name, not a path.".into(),
            ));
        }
    }
    let owner = Arc::new(inspect(tool, ctx, None).await?);
    let root = owner.root.clone();
    let data = owner.data.clone();
    let workspace = opencode_core::normalize_path(&root);
    let Some(name) = name else {
        let review = tokio::task::spawn_blocking(move || review_managed_worktrees(&root, &data))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        if !safe_text(review.repo_root(), 4096) {
            return Err(unavailable());
        }
        let mut rows = Vec::new();
        for item in review.entries() {
            if ![&item.name, &item.branch, &item.head]
                .into_iter()
                .all(|s| safe_text(s, 4096))
            {
                return Err(unavailable());
            }
            rows.push(item.summary());
        }
        if rows.is_empty() {
            rows.push("No managed worktrees found.".to_owned());
        }
        if review.truncated() {
            rows.push("Additional worktrees omitted.".to_owned());
        }
        let output = rows.join("\n");
        let description = format!("Workspace {workspace}\nList managed worktrees in {}\nShare these names, branches, commits and status once?\n{output}",review.repo_root());
        let preview = Arc::new(Preview {
            create: None,
            description,
            output,
        });
        approve(tool, ctx, &owner, &preview).await?;
        tokio::task::spawn_blocking(move || review.recheck())
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        check(tool, ctx, &owner, &preview).await?;
        return Ok(ToolOutput::text(preview.output.clone()));
    };

    let review = tokio::task::spawn_blocking(move || review_worktree_create(&root, &data, &name))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
    if ![
        review.name(),
        review.branch(),
        review.destination(),
        review.repo_root(),
        review.head(),
    ]
    .into_iter()
    .all(|s| safe_text(s, 4096))
    {
        return Err(unavailable());
    }
    let name = review.name();
    let destination = review.destination();
    let description = format!(
        "Workspace {workspace}\nCreate managed worktree {name}\nRepository {}\nBranch {}\nDestination {destination}\nCommit {}\nOnly committed files will be checked out. This chat stays here. No startup script will run.",
        review.repo_root(),review.branch(),review.head()
    );
    let output = format!(
        "Created managed worktree {name} · {} · {}. This chat has not moved.",
        review.branch(),
        review.head()
    );
    let preview = Arc::new(Preview {
        create: Some((name.to_owned(), destination.to_owned())),
        description,
        output,
    });
    approve(tool, ctx, &owner, &preview).await?;
    // Dropping an async tool future cannot stop spawn_blocking itself.
    // A weak token prevents a detached review from acquiring fresh authority.
    let live = Arc::new(());
    let running = Arc::downgrade(&live);
    let handle = tokio::runtime::Handle::current();
    let channel = tool.clone();
    let context = ctx.clone();
    let verified = Arc::clone(&owner);
    let snapshot = Arc::clone(&preview);
    tokio::task::spawn_blocking(move || {
        review.create(|| {
            if running.strong_count() == 0 || context.cancel.is_cancelled() {
                return false;
            }
            let ok = handle.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    check(&channel, &context, &verified, &snapshot),
                )
                .await
                .is_ok_and(|result| result.is_ok())
            });
            ok && running.strong_count() != 0 && !context.cancel.is_cancelled()
        })
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    drop(live);
    if check(tool, ctx, &owner, &preview).await.is_err() {
        return Ok(ToolOutput::text(
            "Created a managed worktree. Details are available in /worktrees.",
        ));
    }
    Ok(ToolOutput::text(preview.output.clone()))
}
