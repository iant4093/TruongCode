//! Local delivery rate for the final measured request in a completed turn.
//! Only provider counts supply the numerator. Keep arrival times in memory,
//! never reconstruct them from history, message length or the turn duration.

use super::{adapter, AppState, Latest, Usage};
use opencode_core::{
    agent::{AgentRunner, TurnOutcome},
    AgentEvent, TurnStopReason,
};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub(super) struct Sample {
    epoch: u64,
    value: f64,
}

struct Stream {
    id: Uuid,
    first: Instant,
    last: Instant,
}

// A single buffered response, very slow storage, or a suspended terminal
// can otherwise look like a real stream. Skip uncertain observations.
const MIN_SPAN: Duration = Duration::from_millis(100);
const MAX_GAP: Duration = Duration::from_secs(30);

impl Stream {
    fn rate(self, id: Uuid, tokens: u32, end: Instant) -> Option<f64> {
        if self.id != id
            || self.last.checked_duration_since(self.first)? < MIN_SPAN
            || end.checked_duration_since(self.last)? > MAX_GAP
        {
            return None;
        }
        let seconds = end.checked_duration_since(self.first)?.as_secs_f64();
        let rate = f64::from(tokens) / seconds;
        (0.1..=3000.0).contains(&rate).then_some(rate)
    }
}

pub(super) struct Clock {
    job: u64,
    epoch: u64,
    steps: u32,
    stream: Option<Stream>,
    last: Option<Uuid>,
    value: Option<f64>,
    finished: bool,
}

impl Clock {
    fn delta(&mut self, id: Uuid, now: Instant) -> bool {
        let stream = self.stream.get_or_insert(Stream {
            id,
            first: now,
            last: now,
        });
        if stream.id != id
            || now
                .checked_duration_since(stream.last)
                .is_none_or(|gap| gap > MAX_GAP)
        {
            return false;
        }
        stream.last = now;
        true
    }

    fn finish_step(&mut self, id: Uuid, step: u32, output: u32, now: Instant) -> bool {
        if self.steps.checked_add(1) != Some(step)
            || self.stream.as_ref().is_some_and(|s| s.id != id)
        {
            return false;
        }
        self.steps = step;
        self.last = Some(id);
        // A tool-only or buffered step has no usable timing. Never carry
        // its timing forward to a different assistant message.
        self.value = self.stream.take().and_then(|s| s.rate(id, output, now));
        true
    }
}

impl Usage {
    pub(in crate::tui) fn clear_rate(&mut self) {
        self.clock = None;
        if let Latest::Reading(step) = &mut self.latest {
            step.rate = None;
        }
    }
}

impl AppState {
    pub(in crate::tui) fn begin_rate(&mut self, job: u64, runner: &AgentRunner) {
        self.usage.clear_rate();
        let config = runner.config();
        if !self.view.output_rate
            || !self.route().is_some_and(|route| {
                route.session == config.session_id
                    && route.workspace == config.workspace_root
                    && route.model == config.model.id
                    && route.provider == config.model.provider
                    && adapter(route.kind) == config.provider.name()
            })
        {
            return;
        }
        self.usage.clock = Some(Clock {
            job,
            epoch: self.transcript_epoch,
            steps: 0,
            stream: None,
            last: None,
            value: None,
            finished: false,
        });
    }

    pub(in crate::tui) fn observe_rate(&mut self, event: &AgentEvent, now: Instant) {
        let Some(mut clock) = self.usage.clock.take() else {
            if matches!(
                event,
                AgentEvent::TextDelta { .. }
                    | AgentEvent::ReasoningDelta { .. }
                    | AgentEvent::StepFinished { .. }
            ) {
                self.usage.clear_rate();
            }
            return;
        };
        let Some(route) = self.route() else { return };
        if !self.view.output_rate || self.cancelling || self.transcript_epoch != clock.epoch {
            return;
        }
        let valid = match event {
            AgentEvent::TextDelta {
                message_id, delta, ..
            }
            | AgentEvent::ReasoningDelta {
                message_id, delta, ..
            } => {
                self.busy
                    && !clock.finished
                    && !self.usage.has_report(*message_id)
                    && (delta.is_empty() || clock.delta(*message_id, now))
            }
            AgentEvent::StepFinished {
                message_id,
                model_id,
                usage,
                step,
                ..
            } => {
                self.busy
                    && !clock.finished
                    && model_id == &route.model
                    && !self.usage.has_report(*message_id)
                    && clock.finish_step(*message_id, *step, usage.output_tokens, now)
            }
            AgentEvent::TurnFinished { steps, reason, .. } => {
                if clock.finished {
                    return;
                }
                clock.finished = true;
                *reason == TurnStopReason::Completed
                    && clock.steps == *steps
                    && clock.stream.is_none()
            }
            AgentEvent::Error { .. } | AgentEvent::ProviderRetry { .. } => false,
            _ => true,
        };
        if valid {
            self.usage.clock = Some(clock);
        }
    }

    pub(in crate::tui) fn finish_rate(&mut self, job: u64, outcome: Option<&TurnOutcome>) {
        let Some(clock) = self.usage.clock.take() else {
            return;
        };
        let Some(outcome) = outcome else {
            return;
        };
        if !self.view.output_rate
            || self.cancelling
            || !clock.finished
            || clock.job != job
            || clock.epoch != self.transcript_epoch
            || Some(outcome.session_id) != self.session_id
            || outcome.reason != TurnStopReason::Completed
            || outcome.steps != clock.steps
            || outcome.final_message_id != clock.last
            || self.reading().is_none()
        {
            return;
        }
        if let Latest::Reading(step) = &mut self.usage.latest {
            if Some(step.id) == clock.last {
                step.rate = clock.value.map(|value| Sample {
                    epoch: clock.epoch,
                    value,
                });
            }
        }
    }

    pub(in crate::tui) fn output_rate(&self) -> Option<String> {
        if !self.view.output_rate || self.busy || self.cancelling {
            return None;
        }
        let sample = self.reading()?.1.rate.as_ref()?;
        (sample.epoch == self.transcript_epoch).then(|| format!("~{:.1} tok/s", sample.value))
    }
}
