//! Only a clean, unoccupied managed checkout can be removed, and only
//! after a complete one-time preview. Git never runs on the terminal loop.
//! The branch and commit history survive. There is no force option.
use super::{
    excerpt_host, safe_text, worktrees, Host, SessionTool, Step, ToolContext, ToolError, ToolOutput,
};
use crate::worktrees::{review_worktree_remove, validate_worktree_name, WorktreeAccess};
use opencode_core::{background_shells::BackgroundShells, PermissionAction};
use opencode_storage::repository::SqliteRepository;
use std::{
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};

fn blocked() -> ToolError {
    ToolError::InvalidInput(
        "Choose an unused, clean managed worktree. Check /worktrees before retrying.".into(),
    )
}

pub(super) struct Preview {
    owner: worktrees::Scope,
    name: String,
    destination: String,
    description: String,
}

pub(super) struct Lease {
    owner: Weak<()>,
    repository: SqliteRepository,
}

impl Preview {
    pub(super) fn verify(&self, host: &Host, ctx: &ToolContext) -> Result<Lease, ToolError> {
        let runtime = &host.runtime;
        let path = Path::new(&self.destination);
        let policy = WorktreeAccess::Remove {
            name: &self.name,
            destination: &self.destination,
        };
        if !host.live_tabs.is_empty()
            || host.workspaces.parked_checkout(path)
            || host.state.user_shell != super::super::UserShell::Off
            || worktrees::scope(host, ctx, None)? != self.owner
            || !policy.permitted_in(&runtime.permission_engine, &runtime.workspace_key)
            || runtime
                .repository
                .worktree_has_sessions(path)
                .map_err(|_| blocked())?
            || !runtime.can_forward_verbatim(&self.description)
            || excerpt_host::reference_protection(runtime, &host.secret_store)
                .map_err(|_| blocked())?
                .contains_diff_value(&self.description)
        {
            return Err(blocked());
        }
        Ok(Lease {
            owner: Arc::downgrade(&host.checkout_owner),
            repository: runtime.repository.clone(),
        })
    }
}

pub(super) async fn execute(
    tool: &SessionTool,
    ctx: &ToolContext,
    name: String,
) -> Result<ToolOutput, ToolError> {
    if !safe_text(&name, 256) || validate_worktree_name(&name).is_err() {
        return Err(blocked());
    }
    let owner = worktrees::inspect(tool, ctx, None).await?;
    let root = owner.root.clone();
    let data = owner.data.clone();
    let review = tokio::task::spawn_blocking(move || review_worktree_remove(&root, &data, &name))
        .await
        .map_err(|_| blocked())?
        .map_err(|_| blocked())?;
    let entry = review.entry();
    let name = entry.name.clone();
    let destination = review.destination().to_owned();
    if ![
        review.repo_root(),
        &name,
        &destination,
        &entry.branch,
        &entry.head,
    ]
    .into_iter()
    .all(|value| safe_text(value, 4096))
        || BackgroundShells::global()
            .reserve_worktree_removal(Path::new(&destination))
            .is_none()
    {
        return Err(blocked());
    }
    let description=format!(
        "Workspace {}\nRemove managed worktree {name}\nRepository {}\nBranch {}\nDestination {destination}\nCommit {}\nOnly this clean checkout will be removed. The branch and commits will be kept. This cannot be undone.",
        opencode_core::normalize_path(&owner.root),review.repo_root(),entry.branch,entry.head
    );
    let preview = Arc::new(Preview {
        owner,
        name,
        destination,
        description,
    });
    let lease = tool
        .exchange(ctx, |reply| Step::Removal(Arc::clone(&preview), reply))
        .await?;
    ctx.check_permission_with_description(
        PermissionAction::Subagent,
        format!("session://worktree_remove/{}", preview.name),
        Some(preview.description.clone()),
    )
    .await?;
    if ctx.cancel.is_cancelled() || lease.owner.strong_count() == 0 {
        return Err(ToolError::Cancelled);
    }
    let live = Arc::new(());
    let task = Arc::downgrade(&live);
    let channel = tool.clone();
    let context = ctx.clone();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        // A writer reservation is held during the last checks. This
        // callback must never lock the host, access SQLite or wait on Git.
        let current = || {
            task.strong_count() != 0
                && lease.owner.strong_count() != 0
                && !context.cancel.is_cancelled()
        };
        if !current() {
            return Err(blocked());
        }
        review
            .remove(
                &lease.repository,
                || {
                    // The blocking Git preparation may have outlived its original
                    // authorization. Ask the foreground host again *before* the
                    // database transaction begins, while the workdir is reserved.
                    if !current() {
                        return false;
                    }
                    let verified = handle.block_on(async {
                        tokio::time::timeout(
                            Duration::from_secs(5),
                            channel.exchange(&context, |tx| Step::Removal(preview, tx)),
                        )
                        .await
                    });
                    verified
                        .is_ok_and(|reply| reply.is_ok_and(|new| new.owner.ptr_eq(&lease.owner)))
                        && current()
                },
                current,
            )
            .map_err(|_| blocked())
    })
    .await
    .map_err(|_| blocked())??;
    drop(live);
    Ok(ToolOutput::text(
        "Removed the reviewed managed checkout. Its branch and commits were kept.",
    ))
}
