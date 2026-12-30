//! Protect the user-visible chat route through the runner's initial write.
use super::{
    AgentRunner, ExplicitPrompt, Runtime, SessionRecord, Uuid, DEFAULT_AGENT_ID, DISPLAY_CHANGED,
};
use opencode_core::{agent::AgentError, Message};

/// SessionOwner already checks identity. An external title edit need
/// not discard the draft, but a new execution mode or model needs review.
pub(super) fn same_route(before: &SessionRecord, now: &SessionRecord) -> bool {
    before.mode == now.mode && before.model_id == now.model_id
}

pub(super) enum Permit {
    Explicit(ExplicitPrompt),
    Local { row: SessionRecord, stamp: Uuid },
}

impl Permit {
    pub(super) fn capture(
        runtime: &Runtime,
        selected: &SessionRecord,
        current: SessionRecord,
        agent: &str,
    ) -> Option<Self> {
        if !same_route(selected, &current) {
            return None;
        }
        let db = &runtime.repository;
        let saved = (agent != DEFAULT_AGENT_ID).then_some(agent);
        let stamp = db.review_submission(&current, saved).ok()??;
        Some(Self::Local {
            row: current,
            stamp,
        })
    }

    pub(super) fn commit(
        &self,
        runtime: &Runtime,
        session: &SessionRecord,
        message: &Message,
        text: &str,
        runner: &AgentRunner,
    ) -> Result<(), AgentError> {
        match self {
            Self::Explicit(p) => p.commit(runtime, session, message, text, runner),
            Self::Local { row, stamp } => {
                if runner.is_cancelled()
                    || !reviewed_route(runtime, runner)
                    || !matches!(
                        runtime
                            .repository
                            .append_reviewed_submission(row, *stamp, message),
                        Ok(true)
                    )
                {
                    return Err(AgentError::Storage(DISPLAY_CHANGED.into()));
                }
                Ok(())
            }
        }
    }
}

fn reviewed_route(runtime: &Runtime, runner: &AgentRunner) -> bool {
    let model = &runner.config().model;
    runtime.loaded.resolve_model(&model.id).is_ok_and(|route| {
        route.model == model && super::catalog_route_current(&runtime.loaded.paths, route)
    })
}

/// A command subtask starts in a fresh worker while the primary stays idle.
/// Neither the worker nor its parent may be redirected during runner setup.
pub(super) struct Child {
    pub parent: SessionRecord,
    pub worker: SessionRecord,
    parent_stamp: Uuid,
    worker_stamp: Uuid,
    created_parent: bool,
}

impl Child {
    pub(super) fn prepare(
        runtime: &Runtime,
        parent: &SessionRecord,
        parent_stamp: Uuid,
        created_parent: bool,
        new: &super::NewSession,
        worker_agent: Option<&str>,
    ) -> Result<Self, String> {
        let db = &runtime.repository;
        let Some((worker, worker_stamp)) = db
            .create_reviewed_child(parent, parent_stamp, new, worker_agent)
            .ok()
            .flatten()
        else {
            if created_parent {
                let _ = db.discard_empty_goal_review(parent, parent_stamp);
            }
            return Err(DISPLAY_CHANGED.into());
        };
        Ok(Self {
            parent: parent.clone(),
            worker,
            parent_stamp,
            worker_stamp,
            created_parent,
        })
    }

    /// Never remove a worker or fresh primary by ID after yielding. Another
    /// connection can have moved, edited, or adopted either of them.
    pub(super) fn discard(&self, runtime: &Runtime) -> bool {
        let db = &runtime.repository;
        matches!(
            db.discard_unstarted_child(&self.worker, self.worker_stamp),
            Ok(true)
        ) && self.created_parent
            && matches!(
                db.discard_empty_goal_review(&self.parent, self.parent_stamp),
                Ok(true)
            )
    }

    pub(super) fn commit(
        &self,
        runtime: &Runtime,
        display: &Runtime,
        runner: &AgentRunner,
        message: &Message,
    ) -> Result<(), AgentError> {
        if runner.is_cancelled()
            || !reviewed_route(runtime, runner)
            || !matches!(
                runtime.repository.append_reviewed_child_submission(
                    &self.parent,
                    self.parent_stamp,
                    &self.worker,
                    self.worker_stamp,
                    message,
                ),
                Ok(true)
            )
        {
            return Err(AgentError::Storage(DISPLAY_CHANGED.into()));
        }
        display
            .snapshot_history
            .invalidate_redo(&display.snapshot_manager, self.parent.id);
        if self.created_parent {
            runtime.announce_session(&self.parent);
        }
        runtime.announce_session(&self.worker);
        Ok(())
    }
}
