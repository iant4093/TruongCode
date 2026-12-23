//! Bind a displayed steering action to a specific running turn. The local
//! queue retains the prompt until the runner accepts it. A new turn for
//! the same session never inherits the old turn's target.
use super::{
    chat_window, AppRuntime, Inner, RunningTurn, Runtime, SessionOwner, SteerPromptResult,
};
use serde::Deserialize;
use std::{collections::VecDeque, sync::Arc};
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Delivery {
    workspace_path: String,
    session_id: Uuid,
    created_at: i64,
    message_id: Uuid,
    prompt: String,
}

/// Only an ID issued by this host for this displayed turn can be withdrawn.
/// The original prompt never needs to cross the bridge again.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Withdrawal {
    workspace_path: String,
    session_id: Uuid,
    created_at: i64,
    turn_id: Uuid,
    message_id: Uuid,
}

struct Receipt {
    owner: SessionOwner,
    turn: Uuid,
    message: Uuid,
    digest: blake3::Hash,
}

// This is a cache of locally issued IDs, never an index of the transcript.
// Expired and unknown IDs always yield an inconclusive result. In particular
// a caller cannot use this command to test arbitrary historical messages.
#[derive(Default)]
pub(super) struct Issued(VecDeque<Receipt>);

impl Issued {
    fn remember(&mut self, receipt: Receipt) {
        const CAP: usize = 128;
        if self.0.len() >= CAP {
            self.0.pop_front();
        }
        self.0.push_back(receipt);
    }

    fn find(&self, message: Uuid) -> Option<&Receipt> {
        self.0
            .iter()
            .rev()
            .find(|receipt| receipt.message == message)
    }
}

impl Inner {
    fn receipt_runtime(&self, receipt: &Receipt) -> Option<&Arc<Runtime>> {
        self.runtime.as_ref().filter(|active| {
            !self.retired
                && !self.transitioning
                && !self.display_switching
                && active.workspace_key == receipt.owner.workspace
                && !self
                    .session
                    .as_ref()
                    .is_some_and(|row| row.id == receipt.owner.id && !receipt.owner.matches(row))
        })
    }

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
            || turn.runner.config().workspace_root != turn.runtime.workspace_root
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
        let mut state = self.inner.lock().await;
        let turn = state
            .displayed_steer(
                &request.workspace_path,
                request.session_id,
                request.created_at,
            )?
            .filter(|turn| turn.id == request.turn_id)
            .ok_or(STALE)?;
        let result = turn.steer_user(&request.prompt)?;
        let receipt = Receipt {
            owner: turn.owner.clone(),
            turn: turn.id,
            message: result.message_id,
            digest: blake3::hash(request.prompt.trim().as_bytes()),
        };
        state.issued_steers.remember(receipt);
        Ok(result)
    }

    /// A true result means a pending entry was removed under the runner's
    /// queue lock. All other results leave normal delivery reconciliation
    /// in charge. Neither this call nor a retry changes shell ownership.
    pub(crate) async fn withdraw_active_steer(&self, request: Withdrawal) -> bool {
        let state = self.inner.lock().await;
        let Ok(Some(turn)) = state.displayed_steer(
            &request.workspace_path,
            request.session_id,
            request.created_at,
        ) else {
            return false;
        };
        let Some(receipt) = state.issued_steers.find(request.message_id) else {
            return false;
        };
        if turn.id != request.turn_id
            || receipt.turn != turn.id
            || receipt.owner.id != request.session_id
            || receipt.owner.workspace != request.workspace_path
            || receipt.owner.created_at != request.created_at
            || receipt.owner.parent.is_some()
        {
            return false;
        }
        // Verify the persisted chat generation and archive decision in a
        // single read. Keep the display lock through the synchronous claim.
        let current = turn
            .runtime
            .repository
            .unarchived_session_owners(&[request.session_id], false);
        if !current.is_ok_and(|owners| {
            matches!(owners.as_slice(),
            [(id, workspace, created)] if *id == receipt.owner.id &&
                workspace == &receipt.owner.workspace && *created == receipt.owner.created_at)
        }) {
            return false;
        }
        turn.runner
            .withdraw_pending_steer(opencode_core::agent::SteerReceipt {
                session_id: request.session_id,
                message_id: request.message_id,
            })
    }

    /// Recover a missed injection event. Absence while the original runner
    /// is live cannot prove cancellation, even if the runner finishes before
    /// SQLite returns. Never hold the app lock across that database read.
    pub(crate) async fn queued_steer_delivered(&self, request: Delivery) -> Option<bool> {
        if !chat_window::external_text(&request.prompt)
            || request.prompt.trim() != request.prompt
            || request.prompt.starts_with(['/', '!'])
            || request.prompt.chars().count() > opencode_core::agent::MAX_STEER_PROMPT_LENGTH
        {
            return None;
        }
        let digest = blake3::hash(request.prompt.as_bytes());
        let (runtime, owner, active) = {
            let state = self.inner.lock().await;
            let receipt = state.issued_steers.find(request.message_id)?;
            if receipt.digest != digest
                || receipt.owner.id != request.session_id
                || receipt.owner.created_at != request.created_at
                || receipt.owner.workspace != request.workspace_path
                || receipt.owner.parent.is_some()
            {
                return None;
            }
            let runtime = Arc::clone(state.receipt_runtime(receipt)?);
            let active = state
                .running
                .get(&request.session_id)
                .is_some_and(|turn| turn.id == receipt.turn);
            (runtime, receipt.owner.clone(), active)
        };
        let source = Arc::clone(&runtime);
        let message = request.message_id;
        let delivered = tokio::task::spawn_blocking(move || {
            let row = owner.read(&source).ok()?;
            source
                .repository
                .steer_delivered(&row, message, &request.prompt)
                .ok()
                .flatten()
        })
        .await
        .ok()
        .flatten()?;
        if active && !delivered {
            return None;
        }
        let state = self.inner.lock().await;
        let receipt = state.issued_steers.find(message)?;
        Arc::ptr_eq(state.receipt_runtime(receipt)?, &runtime).then_some(delivered)
    }
}
