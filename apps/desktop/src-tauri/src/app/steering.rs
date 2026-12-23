//! Bind a displayed steering action to a specific running turn. The local
//! queue retains the prompt until the runner accepts it. A new turn for
//! the same session never inherits the old turn's target.
use super::{AppRuntime, Inner, RunningTurn, SteerPromptResult};
use serde::Deserialize;
use uuid::Uuid;

pub(crate) const STALE: &str = "The active chat or turn changed. Review the message again.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Chat {
    workspace_path: String,
    session_id: Uuid,
    created_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Steer {
    workspace_path: String,
    session_id: Uuid,
    created_at: i64,
    turn_id: Uuid,
    prompt: String,
}

impl Inner {
    // No storage reads here. Snapshots check history ownership separately,
    // and the actual delivery verifies the chat at the point of use.
    pub(super) fn steerable_turn(&self) -> Option<&RunningTurn> {
        let chat = self.session.as_ref()?;
        let runtime = self.runtime.as_ref()?;
        let turn = self.running.get(&chat.id)?;
        if !self.busy
            || self.retired
            || chat.parent_id.is_some()
            || self.pending_turns.contains(&chat.id)
            || chat.workspace_path != runtime.workspace_key
            || turn.runtime.workspace_key != chat.workspace_path
            || !turn.owner.matches(chat)
            || turn.command_parent.is_some()
            || turn.session_id != chat.id
            || turn.runner.config().session_id != chat.id
            || turn.runner.is_cancelled()
        {
            return None;
        }
        Some(turn)
    }

    fn displayed_steer(
        &self,
        workspace: &str,
        session: Uuid,
        created: i64,
    ) -> Result<Option<&RunningTurn>, &'static str> {
        if self.retired
            || self.transitioning
            || self.display_switching
            || self
                .runtime
                .as_ref()
                .is_none_or(|r| r.workspace_key != workspace)
            || self.session.as_ref().is_none_or(|row| {
                row.id != session
                    || row.created_at != created
                    || row.workspace_path != workspace
                    || row.parent_id.is_some()
            })
        {
            return Err(STALE);
        }
        Ok(self.steerable_turn())
    }
}

impl AppRuntime {
    pub(crate) async fn current_steer_turn(&self, request: Chat) -> Result<Option<Uuid>, String> {
        let state = self.inner.lock().await;
        let Some(turn) = state.displayed_steer(
            &request.workspace_path,
            request.session_id,
            request.created_at,
        )?
        else {
            return Ok(None);
        };
        turn.owner.read(&turn.runtime).map_err(|_| STALE)?;
        Ok(Some(turn.id))
    }

    pub(crate) async fn steer_active_turn(
        &self,
        request: Steer,
    ) -> Result<SteerPromptResult, String> {
        // Keep the display lock through synchronous acceptance. Reuse the
        // runner's validation, queue limits and foreground-shell handoff.
        let state = self.inner.lock().await;
        let turn = state
            .displayed_steer(
                &request.workspace_path,
                request.session_id,
                request.created_at,
            )?
            .filter(|turn| turn.id == request.turn_id)
            .ok_or(STALE)?;
        turn.steer_user(&request.prompt)
    }
}
