//! A queued handoff is held by the original tool call, never by a scheduler
//! or the recipient's editable prompt queue. Only a successful completion of
//! the exact reviewed turn can release the waiting call.
use super::{
    primary, stale, Action, Dispatch, Host, PermissionAction, Review, ToolContext, ToolError,
};
use opencode_core::{permission::engine::PermissionMode, TurnStopReason};
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

const LIMIT: Duration = Duration::from_secs(90);

struct Completion {
    stamp: Uuid,
    updated_at: i64,
}

pub(in crate::tui::app) struct Handoff {
    session: Uuid,
    job: u64,
    done: oneshot::Sender<Completion>,
}

impl Handoff {
    pub(in crate::tui::app) fn complete(self, host: &Host, job: u64) {
        if self.done.is_closed()
            || job != self.job
            || self.session != host.session_id
            || host.state.last_exit_code != 0
            || host.state.last_stop != Some(TurnStopReason::Completed)
        {
            return;
        }
        let Ok(row) = primary(&host.runtime, self.session) else {
            return;
        };
        if !host.live_owner_matches(&row) {
            return;
        }
        // Seal the final revision before the host can process other input.
        // A later edit, even one restoring the same text, revokes this grant.
        if let Ok(Some(stamp)) = host.runtime.repository.review_prompt(&row) {
            let _ = self.done.send(Completion {
                stamp,
                updated_at: row.updated_at,
            });
        }
    }
}

pub(super) struct Proposal {
    review: Review,
    completion: Option<oneshot::Receiver<Completion>>,
}

pub(super) fn prepare(
    host: &mut Host,
    ctx: &ToolContext,
    mut action: Action,
) -> Result<Proposal, ToolError> {
    // An already idle chat needs the ordinary immediate new-turn review.
    if let Action::Prompt {
        session_id, queue, ..
    } = &mut action
    {
        *queue &= host.live_tabs.contains_key(session_id);
    }
    let review = super::prepare(host, ctx, action)?;
    let Action::Prompt {
        session_id: id,
        queue: true,
        ..
    } = &review.action
    else {
        return Ok(Proposal {
            review,
            completion: None,
        });
    };
    let row = review.target.as_ref().ok_or_else(stale)?;
    let peer = host.live_tabs.get_mut(id).ok_or_else(stale)?;
    let runner = peer.active_parent(*id).ok_or_else(stale)?;
    let job = peer.active_job.ok_or_else(stale)?;
    if peer.state.live_tab_job != Some(job)
        || !peer.live_owner_matches(row)
        || peer.quitting
        || runner.is_cancelled()
        || runner.mode() != row.mode
        || !peer.same_tab_route(runner)
        || peer
            .runtime
            .exact_primary_model(peer.state.active_agent_label())
            != Some(&runner.config().model)
        || host.runtime.loaded.catalog.model(&row.model_id) != Some(&peer.runtime.model)
        || runner.config().workspace_root != host.runtime.workspace_root
        || peer.runtime.loaded.config.permissions != host.runtime.loaded.config.permissions
        || !peer.runtime.loaded.config.terminal_session_control
        || peer.runtime.permission_engine.mode() != PermissionMode::Interactive
    {
        return Err(stale());
    }
    if peer.activity().waiting()
        || peer.state.queued().is_some()
        || peer
            .handoff_wait
            .as_ref()
            .is_some_and(|pending| !pending.done.is_closed())
    {
        return Err(ToolError::InvalidInput(
            "Choose a running tab with no queued prompt or pending input.".into(),
        ));
    }
    let (done, completion) = oneshot::channel();
    peer.handoff_wait = Some(Handoff {
        session: *id,
        job,
        done,
    });
    Ok(Proposal {
        review,
        completion: Some(completion),
    })
}

async fn wait(
    receiver: oneshot::Receiver<Completion>,
    limit: Duration,
) -> Result<Completion, ToolError> {
    tokio::time::timeout(limit, receiver)
        .await
        .map_err(|_| {
            ToolError::Timeout("The other chat is still busy. No message was sent.".into())
        })?
        .map_err(|_| stale())
}

impl Proposal {
    pub(super) async fn approve(mut self, ctx: &ToolContext) -> Result<Review, ToolError> {
        let review = &mut self.review;
        ctx.check_permission_with_description(
            PermissionAction::Subagent,
            review.resource.clone(),
            Some(review.description.clone()),
        )
        .await?;
        if let Some(receive) = self.completion {
            let finished = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                result = wait(receive, LIMIT) => result?,
            };
            let (Dispatch::Idle(start), Some(row)) = (&mut review.dispatch, &mut review.target)
            else {
                return Err(stale());
            };
            // Only these two fields may advance as a result of the approved
            // turn. All identity, policy, title, model, directory and secret
            // checks must still match at the original tab's commit point.
            row.updated_at = finished.updated_at;
            start.stamp = finished.stamp;
        }
        Ok(self.review)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn queued_delivery_timeout_closes_the_receiver_without_releasing_the_turn() {
        let (send, receive) = oneshot::channel();
        assert!(matches!(
            wait(receive, Duration::ZERO).await,
            Err(ToolError::Timeout(_))
        ));
        assert!(send.is_closed());
        assert_eq!(LIMIT, Duration::from_secs(90));
    }
}
