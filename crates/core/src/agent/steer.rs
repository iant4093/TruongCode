//! Mid-turn steering: prompts submitted while a turn is running and injected at
//! the next step boundary of that turn.
//!
//! A steer is **not** a queued follow-up. While [`super::AgentRunner::run_turn`]
//! is between provider calls (after a step's tool results were persisted, or
//! after a step that produced no tool calls), pending steers are drained in
//! FIFO order: each one is persisted as a normal `Role::User` message in the
//! active session, appended to the runner's in-memory history, announced with
//! [`crate::AgentEvent::SteerInjected`] and therefore visible to the model in
//! the very next `CompletionRequest`. The turn loop then continues, so the
//! final answer can incorporate the steer.
//!
//! # Admission rules
//!
//! * A steer is accepted only while a turn is running and has not been
//!   cancelled: [`SteerError::NotRunning`] otherwise (the clean `No turn is
//!   running.` message the desktop uses to fall back to its follow-up queue).
//! * Whitespace-only prompts are rejected ([`SteerError::Empty`]) and the text
//!   is stored trimmed, like the desktop follow-up queue.
//! * At most [`MAX_PENDING_STEERS`] steers may wait for one step boundary;
//!   additional submissions fail with [`SteerError::TooMany`].
//! * Prompts longer than [`MAX_STEER_PROMPT_LENGTH`] characters fail with
//!   [`SteerError::TooLong`].
//! * Steers never extend the step budget. `max_steps_per_turn` caps the
//!   provider calls of the turn including steps taken after a steer; a steer is
//!   only accepted while at least one provider call remains
//!   ([`SteerError::NoStepsRemaining`]). A steer injected at the boundary
//!   consumes the next step exactly like any other step; the turn still ends
//!   with `MaxSteps` after at most `max_steps_per_turn` provider calls.
//! * **Only while busy:** once the turn loop has decided to finish (a final
//!   step with no tool calls and no pending steer, `MaxSteps`, cancellation or
//!   a provider/store error) the channel closes. A submission racing that
//!   decision fails with [`SteerError::NotRunning`] (or
//!   [`SteerError::Stopping`] while cancellation is draining) and nothing is
//!   persisted, so the caller can queue it as a follow-up without loss.
//! * A caller may [withdraw](super::AgentRunner::withdraw_pending_steer)
//!   an accepted receipt until a step boundary claims it. Withdrawing one
//!   prompt leaves the remaining queue in its original order.
//! * **Stop/cancel:** cancellation clears every pending un-injected steer;
//!   they are never persisted. Steers that were already injected before the
//!   stop stay in the transcript like any other user message.
//!
//! Text-only in v1: images are not accepted by the steering channel (the
//! desktop blocks staging images so no bytes are silently dropped).
//!
//! The channel is a small synchronous mutex so [`super::AgentRunner::steer`]
//! can be called from a Tauri command without awaiting the turn task.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

use uuid::Uuid;

use super::error::AgentError;

/// Maximum number of steers that may be pending for one step boundary.
pub const MAX_PENDING_STEERS: usize = 5;

/// Maximum length of one steer prompt, in characters.
pub const MAX_STEER_PROMPT_LENGTH: usize = 50_000;

/// A steer accepted by a running turn and awaiting injection at the next step
/// boundary. The id is generated at acceptance and returned to the caller as
/// [`SteerReceipt::message_id`]; the persisted `Role::User` message reuses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerMessage {
    pub id: Uuid,
    pub text: String,
}

/// Receipt for an accepted steer: the session and the id the persisted user
/// message will carry. The desktop uses the id for its optimistic transcript
/// entry and de-duplicates the later [`crate::AgentEvent::SteerInjected`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteerReceipt {
    pub session_id: Uuid,
    pub message_id: Uuid,
}

/// Why a steer was refused. `Display` is the clean, user-facing reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerError {
    /// No turn is currently accepting steers (idle, finishing or pre-cancelled).
    NotRunning,
    /// The running turn has been cancelled and is draining; the steer was not
    /// accepted.
    Stopping,
    /// The prompt was empty or whitespace-only.
    Empty,
    /// The prompt exceeded [`MAX_STEER_PROMPT_LENGTH`] characters.
    TooLong,
    /// [`MAX_PENDING_STEERS`] steers are already waiting for the next boundary.
    TooMany,
    /// No provider call remains in this turn's step budget.
    NoStepsRemaining,
}

impl fmt::Display for SteerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            SteerError::NotRunning => "No turn is running.",
            SteerError::Stopping => "The turn is already stopping.",
            SteerError::Empty => "Prompt cannot be empty.",
            SteerError::TooLong => "Prompt is too long to steer.",
            SteerError::TooMany => "Too many steers are already waiting for the next step (max 5).",
            SteerError::NoStepsRemaining => {
                "No steps remain in this turn; queue this prompt as a follow-up instead."
            }
        })
    }
}

impl std::error::Error for SteerError {}

impl From<SteerError> for AgentError {
    fn from(error: SteerError) -> Self {
        AgentError::Config(error.to_string())
    }
}

/// Per-runner steer state shared by all clones of an [`super::AgentRunner`].
///
/// `accepting` is the gate: it is set when a turn actually starts and cleared
/// atomically when the turn finishes, is cancelled or fails. `steps_used` and
/// `max_steps` mirror the turn loop's provider-call counter so a steer can be
/// refused when no step remains to carry it.
#[derive(Debug, Default)]
pub(crate) struct SteerState {
    accepting: bool,
    steps_used: u32,
    max_steps: u32,
    queue: VecDeque<SteerMessage>,
}

impl SteerState {
    /// Open the channel for a new turn with the given step budget. Any stale
    /// pending entry from an earlier turn is discarded (there should be none:
    /// a turn always closes through [`SteerChannel::close`]).
    pub(crate) fn begin(&mut self, max_steps: u32) {
        self.accepting = true;
        self.steps_used = 0;
        self.max_steps = max_steps;
        self.queue.clear();
    }

    /// Record the number of provider calls attempted so far in the active turn.
    pub(crate) fn set_steps_used(&mut self, steps: u32) {
        self.steps_used = steps;
    }

    /// Validate and enqueue one prompt. `None` means the channel is closed.
    pub(crate) fn submit(&mut self, prompt: &str) -> Result<SteerMessage, SteerError> {
        if !self.accepting {
            return Err(SteerError::NotRunning);
        }
        if self.steps_used >= self.max_steps {
            return Err(SteerError::NoStepsRemaining);
        }
        let text = prompt.trim();
        if text.is_empty() {
            return Err(SteerError::Empty);
        }
        if text.chars().count() > MAX_STEER_PROMPT_LENGTH {
            return Err(SteerError::TooLong);
        }
        if self.queue.len() >= MAX_PENDING_STEERS {
            return Err(SteerError::TooMany);
        }
        let message = SteerMessage {
            id: Uuid::new_v4(),
            text: text.to_owned(),
        };
        self.queue.push_back(message.clone());
        Ok(message)
    }

    /// Removal and both boundary drains run under the same queue lock.
    /// Keep the remaining prompts in their original order.
    pub(crate) fn withdraw(&mut self, id: Uuid) -> bool {
        if !self.accepting {
            return false;
        }
        let Some(index) = self.queue.iter().position(|message| message.id == id) else {
            return false;
        };
        self.queue.remove(index).is_some()
    }

    /// Drain every pending steer in FIFO order (used at a step boundary).
    pub(crate) fn take_pending(&mut self) -> Vec<SteerMessage> {
        self.queue.drain(..).collect()
    }

    /// Close the channel. Returns how many pending steers were dropped without
    /// being injected; the caller must not persist them.
    pub(crate) fn close(&mut self) -> usize {
        self.accepting = false;
        let dropped = self.queue.len();
        self.queue.clear();
        dropped
    }

    /// Atomic final-boundary decision: if a steer is waiting, drain it and
    /// leave the channel open (the turn continues); otherwise close the channel
    /// so a steer racing the finish is refused instead of being stranded in a
    /// dead queue.
    pub(crate) fn take_or_close(&mut self) -> Option<Vec<SteerMessage>> {
        if self.queue.is_empty() {
            self.accepting = false;
            return None;
        }
        Some(self.queue.drain(..).collect())
    }

    /// Whether a turn currently owns the channel.
    pub(crate) fn is_accepting(&self) -> bool {
        self.accepting
    }

    /// Number of steers waiting for the next step boundary.
    pub(crate) fn pending(&self) -> usize {
        self.queue.len()
    }
}

/// Mutex wrapper around [`SteerState`] with poison recovery (the runner never
/// panics on a poisoned steer lock).
#[derive(Debug, Default)]
pub(crate) struct SteerChannel {
    state: Mutex<SteerState>,
    submitted: tokio::sync::Notify,
}

impl SteerChannel {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn submit(&self, prompt: &str) -> Result<SteerMessage, SteerError> {
        let accepted = self.with(|state| state.submit(prompt))?;
        self.submitted.notify_waiters();
        Ok(accepted)
    }

    /// Register before inspecting the queue so a concurrent steer cannot
    /// slip between the pending check and suspension.
    pub(crate) async fn wait_for_input(&self) {
        loop {
            let notification = self.submitted.notified();
            if self.with(|state| state.pending()) > 0 {
                return;
            }
            // The prompt may have been withdrawn before this task woke.
            notification.await;
        }
    }

    /// Run `action` under the lock, recovering a poisoned mutex.
    pub(crate) fn with<R>(&self, action: impl FnOnce(&mut SteerState) -> R) -> R {
        match self.state.lock() {
            Ok(mut guard) => action(&mut guard),
            Err(poisoned) => action(&mut poisoned.into_inner()),
        }
    }
}

/// RAII guard that owns the steer channel for one turn: opens it when the turn
/// starts and closes it (dropping any un-injected steers) on every exit path —
/// completion, `MaxSteps`, cancellation, provider/store failure or panic.
pub(crate) struct SteerTurnGuard {
    channel: Arc<SteerChannel>,
}

impl SteerTurnGuard {
    pub(crate) fn begin(channel: Arc<SteerChannel>, max_steps: u32) -> Self {
        channel.with(|state| state.begin(max_steps));
        Self { channel }
    }
}

impl Drop for SteerTurnGuard {
    fn drop(&mut self) {
        self.channel.with(|state| {
            state.close();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_validates_and_queues_fifo() {
        let mut state = SteerState::default();
        assert_eq!(state.submit("hello"), Err(SteerError::NotRunning));
        state.begin(3);
        assert_eq!(state.submit("   "), Err(SteerError::Empty));
        assert_eq!(
            state.submit(&"x".repeat(MAX_STEER_PROMPT_LENGTH + 1)),
            Err(SteerError::TooLong)
        );
        let first = state.submit("  first  ").expect("first accepted");
        let second = state.submit("second").expect("second accepted");
        assert_eq!(first.text, "first");
        assert_ne!(first.id, second.id);
        let pending = state.take_pending();
        assert_eq!(
            pending.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        assert!(state.take_pending().is_empty(), "drained once only");
    }

    #[tokio::test]
    async fn passive_waits_recheck_after_withdrawal_or_another_claim() {
        let channel = SteerChannel::new();
        channel.with(|state| state.begin(3));
        let mut one = std::pin::pin!(channel.wait_for_input());
        let mut two = std::pin::pin!(channel.wait_for_input());
        assert!(futures::poll!(one.as_mut()).is_pending());
        assert!(futures::poll!(two.as_mut()).is_pending());
        let discard = channel.submit("withdraw").unwrap();
        assert!(channel.with(|state| state.withdraw(discard.id)));
        assert!(futures::poll!(one.as_mut()).is_pending());
        assert!(futures::poll!(two.as_mut()).is_pending());

        let first = channel.submit("first").unwrap();
        assert!(futures::poll!(one.as_mut()).is_ready());
        assert_eq!(channel.with(SteerState::take_pending), vec![first]);
        assert!(futures::poll!(two.as_mut()).is_pending());
        let next = channel.submit("next").unwrap();
        assert!(futures::poll!(two.as_mut()).is_ready());
        assert_eq!(channel.with(SteerState::take_pending), vec![next]);
    }

    #[test]
    fn either_boundary_or_withdrawal_can_claim_the_middle_prompt_once() {
        for final_step in [false, true] {
            let channel = SteerChannel::new();
            channel.with(|state| state.begin(3));
            let first = channel.submit("first").unwrap();
            let middle = channel.submit("middle").unwrap();
            let last = channel.submit("last").unwrap();
            let start = std::sync::Barrier::new(2);
            let (withdrawn, claimed) = std::thread::scope(|threads| {
                let withdrawal = threads.spawn(|| {
                    start.wait();
                    channel.with(|state| state.withdraw(middle.id))
                });
                start.wait();
                let claimed = channel.with(|state| {
                    if final_step {
                        state.take_or_close().unwrap()
                    } else {
                        state.take_pending()
                    }
                });
                (withdrawal.join().unwrap(), claimed)
            });
            assert!(!channel.with(|state| state.withdraw(middle.id)));
            let expected = if withdrawn {
                vec![first, last]
            } else {
                vec![first, middle, last]
            };
            assert_eq!(claimed, expected);
            assert_eq!(channel.with(|state| state.pending()), 0);
        }
    }

    #[test]
    fn queue_is_bounded() {
        let mut state = SteerState::default();
        state.begin(10);
        for index in 0..MAX_PENDING_STEERS {
            state
                .submit(&format!("steer {index}"))
                .expect("within pending cap");
        }
        assert_eq!(state.submit("one too many"), Err(SteerError::TooMany));
        assert_eq!(state.pending(), MAX_PENDING_STEERS);
    }

    #[test]
    fn step_budget_gates_acceptance() {
        let mut state = SteerState::default();
        state.begin(2);
        state.set_steps_used(1);
        assert!(state.submit("still room").is_ok());
        state.set_steps_used(2);
        assert_eq!(state.submit("no room"), Err(SteerError::NoStepsRemaining));
    }

    #[test]
    fn close_drops_pending_and_refuses_new_steers() {
        let mut state = SteerState::default();
        state.begin(3);
        state.submit("waiting").expect("accepted");
        assert_eq!(state.close(), 1);
        assert!(!state.is_accepting());
        assert_eq!(state.pending(), 0);
        assert_eq!(state.submit("late"), Err(SteerError::NotRunning));
        // A new turn reopens the channel with a clean queue.
        state.begin(2);
        assert!(state.is_accepting());
        assert!(state.submit("next turn").is_ok());
    }
}
