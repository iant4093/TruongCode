//! Headless calls never negotiate forms. Record a failure only for a
//! request that the server returned to this foreground run's own tool.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use opencode_integrations::mcp::{McpForm, McpFormHandler, McpFormOutcome};
use uuid::Uuid;

pub(super) const MESSAGE: &str =
    "An MCP tool requested input this run cannot provide. No form response was sent. Use an interactive session to review the request.";

pub(super) struct RunInput {
    owner: Uuid,
    unanswered: AtomicBool,
}

impl RunInput {
    pub(super) fn new(owner: Uuid) -> Self {
        Self {
            owner,
            unanswered: AtomicBool::new(false),
        }
    }

    pub(super) fn unanswered(&self) -> bool {
        self.unanswered.load(Ordering::Acquire)
    }
}

#[async_trait::async_trait]
impl McpFormHandler for RunInput {
    fn accepts_forms(&self) -> bool {
        false
    }

    fn input_rejected(&self, session_id: Uuid) {
        if session_id == self.owner {
            self.unanswered.store(true, Ordering::Release);
        }
    }

    async fn ask(&self, session_id: Uuid, _: &str, _: Arc<McpForm>) -> McpFormOutcome {
        self.input_rejected(session_id);
        McpFormOutcome::Unavailable
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_foreground_owner_can_fail_a_run() {
        let owner = Uuid::new_v4();
        let run = RunInput::new(owner);
        assert!(!run.accepts_forms());
        run.input_rejected(Uuid::new_v4());
        assert!(!run.unanswered());
        run.input_rejected(owner);
        run.input_rejected(Uuid::new_v4());
        assert!(run.unanswered());
        assert!(!RunInput::new(owner).unanswered());
    }
}
