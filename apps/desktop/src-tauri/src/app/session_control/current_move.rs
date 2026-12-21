//! Propose the normal Move dialog without ever moving a running session.
//! A suggestion is private to the initiating desktop and the exact displayed
//! turn. Its ticket cannot be passed to the command which commits a move.

use super::super::RunningTurn;
use super::{
    changed, primary, worktrees::can_inspect, AppRuntime, Guard, Inner, Origin, Runtime,
    ToolContext, ToolError, ToolOutput, DEFAULT_AGENT_ID,
};
use crate::{
    dto::{ProposedMove, WorkspaceSnapshot},
    worktrees::{review_worktree_move, ReviewedWorktreeMove},
};
use opencode_core::AgentMode;
use std::{
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use uuid::Uuid;

const OFFER_LIFETIME: Duration = Duration::from_secs(90);

pub(in crate::app) struct CurrentMove {
    pub(in crate::app) id: Uuid,
    session: Uuid,
    created_at: i64,
    turn: Uuid,
    display: Weak<Runtime>,
    credentials: Arc<Guard>,
    pub(in crate::app) target: Arc<ReviewedWorktreeMove>,
    ready: Option<Instant>,
}

impl CurrentMove {
    pub(in crate::app) fn owns(&self, state: &Inner) -> bool {
        !state.retired
            && !state.transitioning
            && !state.display_switching
            && state.agent == DEFAULT_AGENT_ID
            && state.mode == AgentMode::Build
            && state
                .runtime
                .as_ref()
                .is_some_and(|active| self.display.ptr_eq(&Arc::downgrade(active)))
            && state.session.as_ref().is_some_and(|s| {
                s.id == self.session && s.created_at == self.created_at && s.parent_id.is_none()
            })
            && state.check_worktree_removal().is_ok()
            && match self.ready {
                Some(since) => {
                    since.elapsed() < OFFER_LIFETIME && !state.session_turn_busy(self.session)
                }
                None => state.running.get(&self.session).is_some_and(|job| {
                    job.id == self.turn
                        && job.command_parent.is_none()
                        && !job.runner.is_cancelled()
                }),
            }
    }

    pub(in crate::app) fn finish(&mut self, turn: &RunningTurn, completed: bool) {
        if self.turn == turn.id
            && completed
            && !turn.runner.is_cancelled()
            && !turn.runtime.permission_tracker.is_denied()
            && turn.queued_review.strong_count() == 0
        {
            self.ready = Some(Instant::now());
        }
    }

    // The same Git handle and settings survive the transition from a live
    // tool to a review made from the final, persisted conversation.
    pub(in crate::app) fn authorized(&self, active: &Arc<Runtime>) -> bool {
        self.display.ptr_eq(&Arc::downgrade(active))
            && active.loaded.config.session_control
            && active.handoff_settings_current()
            && self.target.permitted(&active.permission_engine)
            && self.target.is_current()
            && Origin::credentials(active).is_ok_and(|snapshot| snapshot == *self.credentials)
            && primary(active, self.session)
                .is_ok_and(|s| s.created_at == self.created_at && s.mode == AgentMode::Build)
    }

    pub(in crate::app) fn ready_for(&self, state: &Inner, session: Uuid, path: &str) -> bool {
        self.session == session
            && self.target.destination() == path
            && self.ready.is_some()
            && self.owns(state)
            && state.runtime.as_ref().is_some_and(|r| self.authorized(r))
    }
}

impl AppRuntime {
    /// Keep private suggestions out of generic snapshots and paired clients.
    pub(crate) async fn desktop_bootstrap(&self) -> Result<WorkspaceSnapshot, String> {
        let mut snapshot = self.bootstrap().await?;
        if !snapshot.busy {
            let state = self.inner.lock().await;
            if let (Some(offer), Some(chat)) = (&state.proposed_move, &snapshot.session) {
                if offer.ready_for(&state, chat.id, offer.target.destination())
                    && state
                        .runtime
                        .as_ref()
                        .is_some_and(|runtime| runtime.workspace_key == snapshot.workspace_path)
                {
                    snapshot.proposed_move = Some(ProposedMove {
                        request_id: offer.id,
                        session_id: offer.session,
                        destination: offer.target.destination().to_owned(),
                    });
                }
            }
        }
        Ok(snapshot)
    }
}

pub(super) async fn execute(
    app: &AppRuntime,
    origin: Origin,
    ctx: &ToolContext,
    name: String,
) -> Result<ToolOutput, ToolError> {
    if !can_inspect(&origin) || ctx.cancel.is_cancelled() {
        return Err(changed());
    }
    let (display, turn) = {
        let state = app.inner.lock().await;
        if state.proposed_move.is_some()
            || state.session.as_ref().is_none_or(|s| s.id != origin.id)
            || !origin.current(&state)
        {
            return Err(changed());
        }
        (
            state.runtime.clone().ok_or_else(changed)?,
            state.displayed_turn_id().ok_or_else(changed)?,
        )
    };
    let root = origin.runtime.workspace_root.clone();
    let data = origin.runtime.loaded.paths.data_dir.clone();
    let target = tokio::task::spawn_blocking(move || review_worktree_move(&root, &data, &name))
        .await
        .map_err(|_| changed())?
        .map_err(|_| changed())?;
    let details = target
        .current_chat_proposal(origin.id, &origin.runtime.workspace_key)
        .ok_or_else(changed)?;
    let proposal = CurrentMove {
        id: Uuid::new_v4(),
        session: origin.id,
        created_at: primary(&origin.runtime, origin.id)?.created_at,
        turn,
        display: Arc::downgrade(&display),
        credentials: origin.credentials.clone(),
        target: Arc::new(target),
        ready: None,
    };
    let valid = |state: &Inner| {
        state.proposed_move.is_none()
            && !ctx.cancel.is_cancelled()
            && origin.current(state)
            && proposal.owns(state)
            && proposal.authorized(&display)
            && proposal.target.permitted(&origin.runtime.permission_engine)
    };
    {
        let state = app.inner.lock().await;
        if !valid(&state) {
            return Err(changed());
        }
    }
    let resource = format!("move/{}/{}", origin.id, proposal.target.entry().name);
    origin.approve(ctx, &resource, details).await?;
    let target = Arc::clone(&proposal.target);
    tokio::task::spawn_blocking(move || target.recheck())
        .await
        .map_err(|_| changed())?
        .map_err(|_| changed())?;
    let mut state = app.inner.lock().await;
    if !valid(&state) {
        return Err(changed());
    }
    state.proposed_move = Some(proposal);
    Ok(ToolOutput::text("Requested a move review after this turn. The workspace is unchanged. Finish the turn and wait for the user to confirm before doing any work in the destination."))
}
