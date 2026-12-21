//! Move another unopened chat family after displaying its actual identities,
//! destination and local state that will be cleared. No host is started at
//! the destination and no project startup instructions are evaluated.
use super::{
    excerpt_host, primary, safe_text, worktrees, Host, SessionTool, Step, ToolContext, ToolError,
    ToolOutput,
};
use crate::worktrees::{review_worktree_move, validate_worktree_name, ReviewedWorktreeMove};
use opencode_core::{
    background_shells::{BackgroundShells, ShellEntry},
    AgentEvent, PermissionAction,
};
use opencode_storage::repository::SessionMoveReview;
use std::{path::Path, sync::Arc};
use uuid::Uuid;

fn unavailable() -> ToolError {
    ToolError::InvalidInput("Choose another idle, unopened chat and a managed worktree. Review the move again or use /move.".into())
}

pub(super) struct Target {
    owner: worktrees::Scope,
    id: Uuid,
    to: ReviewedWorktreeMove,
}

pub(super) struct Review {
    target: Target,
    family: SessionMoveReview,
    jobs: Vec<Arc<ShellEntry>>,
    description: String,
}

fn jobs(family: &SessionMoveReview) -> Vec<Arc<ShellEntry>> {
    let mut jobs: Vec<_> = family
        .sessions()
        .flat_map(|row| BackgroundShells::global().list(row.id))
        .collect();
    jobs.sort_by(|a, b| a.id().cmp(b.id()));
    jobs
}

impl Target {
    pub(super) fn preview(self, host: &Host, ctx: &ToolContext) -> Result<Review, ToolError> {
        let row = primary(&host.runtime, self.id)?;
        let family = host
            .runtime
            .repository
            .review_session_move(self.id)
            .map_err(|_| unavailable())?;
        if family.root() != &row {
            return Err(unavailable());
        }
        let workspace = &host.runtime.workspace_key;
        let details = self
            .to
            .agent_preview(ctx.session_id, workspace, &family)
            .ok_or_else(unavailable)?;
        let review = Review {
            target: self,
            jobs: jobs(&family),
            family,
            description: format!("Workspace {workspace}\n{details}"),
        };
        review.check(host, ctx)?;
        Ok(review)
    }
}

impl Review {
    // Also runs inside the SQLite writer transaction. Never enter storage,
    // invoke Git, or send anything to the terminal from this guard.
    fn idle(&self, host: &Host, ctx: &ToolContext) -> bool {
        let current = jobs(&self.family);
        !ctx.cancel.is_cancelled()
            && !host.quitting
            && self.target.to.is_current()
            && current.len() == self.jobs.len()
            && current.iter().zip(&self.jobs).all(|(entry, previous)| {
                Arc::ptr_eq(entry, previous) && !entry.status().is_running()
            })
            && self.family.sessions().all(|row| {
                let id = row.id;
                id != host.session_id
                    && host.state.tabs.find(id).is_none()
                    && !host.state.tabs.running.contains_key(&id)
                    && !host.live_tabs.contains_key(&id)
                    && !host.state.tab_has_draft(id)
                    && host.deferred_shell != Some(id)
                    && !host
                        .workspaces
                        .parked_for_move(Path::new(self.target.to.destination()), id)
                    && BackgroundShells::global().pending_notice_count(id) == 0
            })
    }

    fn check(&self, host: &Host, ctx: &ToolContext) -> Result<(), ToolError> {
        let protected = excerpt_host::reference_protection(&host.runtime, &host.secret_store)
            .map_err(|_| unavailable())?;
        if worktrees::scope(host, ctx, None)? != self.target.owner
            || !self.target.to.permitted(&host.runtime.permission_engine)
            || !self.idle(host, ctx)
            || protected.contains_diff_value(&self.description)
            || !host.runtime.can_forward_verbatim(&self.description)
        {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(super) fn apply(
        &self,
        host: &mut Host,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let target = &self.target.to;
        let _claim = BackgroundShells::global()
            .claim_workdir(Path::new(target.destination()))
            .ok_or_else(unavailable)?;
        self.check(host, ctx)?;
        let moved = host
            .runtime
            .repository
            .move_session_if_allowed(ctx.session_id, &self.family, target.destination(), || {
                self.idle(host, ctx)
            })
            .map_err(|_| unavailable())?;
        if !moved.changed {
            return Err(unavailable());
        }
        for id in moved.moved_session_ids {
            BackgroundShells::global().remove_finished(id);
            host.runtime
                .snapshot_history
                .clear_session(&host.runtime.snapshot_manager, id);
            host.state.tabs.forget(id);
            host.state.followups.forget(id);
        }
        let id = self.target.id;
        host.runtime.events.publish(AgentEvent::SessionUpdated {
            session_id: id,
            title: None,
            updated_at: moved.session.updated_at,
        });
        Ok(ToolOutput::text(format!(
            "Moved chat {id} and its reviewed children. No files were moved."
        )))
    }
}

pub(super) async fn execute(
    tool: &SessionTool,
    ctx: &ToolContext,
    id: Uuid,
    name: String,
) -> Result<ToolOutput, ToolError> {
    if id == ctx.session_id || !safe_text(&name, 256) || validate_worktree_name(&name).is_err() {
        return Err(unavailable());
    }
    let owner = worktrees::inspect(tool, ctx, None).await?;
    let target = tokio::task::spawn_blocking(move || {
        let to =
            review_worktree_move(&owner.root, &owner.data, &name).map_err(|_| unavailable())?;
        Ok::<_, ToolError>(Target { owner, id, to })
    })
    .await
    .map_err(|_| unavailable())??;
    let review = tool
        .exchange(ctx, |tx| Step::ReviewMove(Box::new(target), tx))
        .await?;
    let resource = format!("session://move/{id}/{}", review.target.to.entry().name);
    ctx.check_permission_with_description(
        PermissionAction::Subagent,
        resource,
        Some(review.description.clone()),
    )
    .await?;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let review = tokio::task::spawn_blocking(move || {
        review.target.to.recheck().map_err(|_| unavailable())?;
        Ok::<_, ToolError>(review)
    })
    .await
    .map_err(|_| unavailable())??;
    tool.exchange(ctx, |tx| Step::ApplyMove(Box::new(review), tx))
        .await
}
