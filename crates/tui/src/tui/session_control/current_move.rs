//! A running chat cannot switch its own workspace. A one-use permit can
//! request the normal Move confirmation after a clean foreground finish.
//! The user reviews the final history, including the requesting turn.
use super::{
    excerpt_host, safe_text, stale, worktrees, Host, SessionTool, Step, ToolContext, ToolError,
    ToolOutput,
};
use crate::worktrees::{review_worktree_move, validate_worktree_name, ReviewedWorktreeMove};
use opencode_core::PermissionAction;
use std::sync::{Arc, Weak};
use uuid::Uuid;

pub(in crate::tui::app) struct CurrentMove {
    owner: worktrees::Scope,
    chat: Uuid,
    to: Arc<ReviewedWorktreeMove>,
    lease: Option<Weak<()>>,
    description: String,
}

impl CurrentMove {
    fn still_current(&self, host: &Host) -> bool {
        host.session_id == self.chat
            && !host.quitting
            && host.live_tabs.is_empty()
            && self
                .lease
                .as_ref()
                .is_none_or(|lease| lease.ptr_eq(&Arc::downgrade(&host.checkout_owner)))
            && !host.state.tab_has_draft(self.chat)
            && host.handoff_wait.is_none()
            && self.to.is_current()
            && self.to.permitted(&host.runtime.permission_engine)
            && host.runtime.can_forward_verbatim(&self.description)
            && excerpt_host::reference_protection(&host.runtime, &host.secret_store)
                .is_ok_and(|p| !p.contains_diff_value(&self.description))
    }

    pub(super) fn check(&mut self, host: &Host, ctx: &ToolContext) -> Result<(), ToolError> {
        if host.proposed_move.is_some()
            || worktrees::scope(host, ctx, None)? != self.owner
            || !self.still_current(host)
        {
            return Err(stale());
        }
        self.lease = Some(Arc::downgrade(&host.checkout_owner));
        Ok(())
    }

    pub(in crate::tui::app) async fn offer(self, host: &mut Host, job: u64) -> bool {
        if job != self.owner.job
            || self.lease.is_none()
            || !self.still_current(host)
            || !host.check_workspace_owner(self.chat).is_ok_and(|row| {
                row.created_at == self.owner.owner_created_at
                    && row.mode == opencode_core::AgentMode::Build
                    && row.model_id == host.state.model_id
            })
        {
            return false;
        }
        host.propose_current_move(self.chat, self.to).await.is_ok()
    }
}

pub(super) async fn execute(
    tool: &SessionTool,
    ctx: &ToolContext,
    name: String,
) -> Result<ToolOutput, ToolError> {
    if !safe_text(&name, 256) || validate_worktree_name(&name).is_err() {
        return Err(ToolError::InvalidArguments(
            "Invalid arguments: use a managed worktree name.".into(),
        ));
    }
    let owner = worktrees::inspect(tool, ctx, None).await?;
    let chat = ctx.session_id;
    let proposal = tokio::task::spawn_blocking(move || {
        let to = review_worktree_move(&owner.root, &owner.data, &name).map_err(|_| stale())?;
        let workspace = opencode_core::normalize_path(&owner.root);
        let details = to
            .current_chat_proposal(chat, &workspace)
            .ok_or_else(stale)?;
        Ok::<_, ToolError>(Box::new(CurrentMove {
            chat,
            owner,
            to: Arc::new(to),
            lease: None,
            description: format!("Workspace {workspace}\n{details}"),
        }))
    })
    .await
    .map_err(|_| stale())??;
    let proposal = tool
        .exchange(ctx, |tx| Step::CheckCurrent(proposal, tx))
        .await?;
    ctx.check_permission_with_description(
        PermissionAction::Subagent,
        format!("session://move/{chat}/{}", proposal.to.entry().name),
        Some(proposal.description.clone()),
    )
    .await?;
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let proposal = tokio::task::spawn_blocking(move || {
        proposal.to.recheck().map_err(|_| stale())?;
        Ok::<_, ToolError>(proposal)
    })
    .await
    .map_err(|_| stale())??;
    tool.exchange(ctx, |tx| Step::OfferCurrent(proposal, tx))
        .await
}
