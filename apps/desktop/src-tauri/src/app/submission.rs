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
