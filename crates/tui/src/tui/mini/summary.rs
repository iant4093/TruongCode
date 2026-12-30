//! Live turn summaries. Only an owned foreground runner can start a
//! measurement. Keep the clock and one running token total separate from
//! session totals, which can be partial after bounded history replay.
use crate::tui::{
    state::{format_tokens, AppState, TranscriptEntry},
    usage::percent,
};
use opencode_core::{
    agent::{context_tokens, AgentRunner, TurnOutcome},
    event::TurnStopReason,
    AgentMode, TokenUsage,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Debug)]
pub(in crate::tui) struct Measurement {
    job: u64,
    pub(super) first_entry: usize,
    session: Uuid,
    epoch: u64,
    workspace: PathBuf,
    started: Instant,
    model: String,
    mode: AgentMode,
    adapter: Option<&'static str>,
    limit: u32,
    reports: u32,
    latest: Option<Uuid>,
    totals: Option<Totals>,
    finished: Option<(u32, TurnStopReason)>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Totals {
    tokens: u64,
    context: u64,
}

impl Measurement {
    // The running card must belong to the last complete provider step
    // of this foreground turn. Lag or a stale owner invalidates the hint.
    pub(super) fn current_step(&self, state: &AppState, message: Uuid) -> bool {
        state.busy
            && !state.cancelling
            && state.session_id == Some(self.session)
            && state.worker_parent.is_none()
            && state.mini_replay.is_some()
            && state.workspace_root == self.workspace
            && state.transcript_epoch == self.epoch
            && state.model_id == self.model
            && state.mode == self.mode
            && self.finished.is_none()
            && self.totals.is_some()
            && !message.is_nil()
            && self.latest == Some(message)
    }

    pub(in crate::tui) fn missed(&mut self) {
        self.totals = None;
    }

    // Caller deduplicates against the same assistant IDs as the usage meter.
    pub(in crate::tui) fn step(&mut self, id: Uuid, step: u32, model: &str, usage: TokenUsage) {
        let Some(adapter) = self.adapter else {
            self.missed();
            return;
        };
        if self.finished.is_some()
            || model != self.model
            || self.reports.checked_add(1) != Some(step)
        {
            self.missed();
            return;
        }
        let context = context_tokens(adapter, usage);
        if context <= u64::from(usage.output_tokens) {
            // A missing prompt measurement is not a zero-token prompt.
            self.missed();
            return;
        }
        self.reports = step;
        self.latest = Some(id);
        self.totals = self.totals.and_then(|previous| {
            Some(Totals {
                tokens: previous.tokens.checked_add(context)?,
                context,
            })
        });
    }

    pub(in crate::tui) fn finished(&mut self, steps: u32, reason: TurnStopReason) {
        if self.finished.replace((steps, reason)).is_some() {
            self.missed();
        }
    }
}

/// A local Mini receipt. It contains no prompt, model ID, agent name,
/// provider, workspace name, tool metadata or arbitrary printable text.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnSummary {
    pub(super) id: Uuid,
    // The final persisted assistant identity is authoritative even if
    // the terminal missed a tool event during a busy streaming turn.
    pub(super) first_entry: usize,
    pub(super) answer: Option<Uuid>,
    /// Earlier assistant IDs whose complete text is a verified prefix
    /// of this answer. Never store provider text on a summary.
    pub(super) fragments: Vec<Uuid>,
    session: Uuid,
    epoch: u64,
    visible: bool,
    pub(super) reason: TurnStopReason,
    elapsed: Duration,
    steps: Option<u32>,
    mode: AgentMode,
    totals: Option<Totals>,
    limit: u32,
}

impl TurnSummary {
    pub(super) fn owns(&self, state: &AppState) -> bool {
        state.mini_replay.is_some()
            && state.worker_parent.is_none()
            && state.session_id == Some(self.session)
            && state.transcript_epoch == self.epoch
    }

    pub(in crate::tui) fn visible(&self, state: &AppState) -> bool {
        self.visible
            && state.view.show_turn_summary()
            && (!state.quiet_mini() || state.view.explicit_turn_summary())
            && self.owns(state)
    }

    pub(in crate::tui) fn line(&self, width: usize, mono: bool, native: bool) -> String {
        let label = match self.reason {
            TurnStopReason::Completed => "Done",
            TurnStopReason::Cancelled => "Cancelled",
            TurnStopReason::Error => "Error",
            TurnStopReason::MaxSteps => "Step limit",
        };
        let mut text = String::new();
        let mut add = |value: &str| {
            let sep = if text.is_empty() {
                ""
            } else if mono {
                " - "
            } else {
                " · "
            };
            if text.chars().count() + sep.chars().count() + value.len() <= width {
                text.push_str(sep);
                text.push_str(value);
            }
        };
        // The full transcript keeps explicit cancellation and error notices.
        if native || self.reason == TurnStopReason::Completed {
            add(label);
        }
        let secs = self.elapsed.as_secs();
        let millis = self.elapsed.as_millis();
        if millis == 0 {
            add("<1ms");
        } else if secs == 0 {
            add(&format!("{millis}ms"));
        } else if secs < 60 {
            add(&format!("{secs}.{}s", self.elapsed.subsec_millis() / 100));
        } else {
            add(&format!("{}m {:02}s", secs / 60, secs % 60));
        }
        // The step-limit warning in the full transcript already includes
        // the exact number of attempts. Native output excludes notices.
        if let Some(n) = self
            .steps
            .filter(|_| native || self.reason != TurnStopReason::MaxSteps)
        {
            add(&format!("{n} {}", if n == 1 { "step" } else { "steps" }));
        }
        if let Some(totals) = self.totals {
            add(&format!("{} tok", format_tokens(totals.tokens)));
            if self.limit > 0 {
                add(&format!(
                    "ctx {}",
                    percent(totals.context, u64::from(self.limit))
                ));
            }
        }
        add(self.mode.as_str());
        text
    }
}

/// A copy may join output-length continuations only if the runner's
/// complete text matched these exact rows. Replaying a chat drops the map.
#[derive(Debug, Default)]
pub(in crate::tui) struct ReplyGroups {
    pending: Option<Window>,
    fragments: std::collections::HashMap<Uuid, Group>,
}

#[derive(Debug)]
struct Window {
    session: Uuid,
    workspace: PathBuf,
    job: u64,
    epoch: u64,
    first: usize,
}

#[derive(Clone, Copy, Debug)]
struct Group {
    first: usize,
    end: usize,
    answer: Uuid,
}

impl ReplyGroups {
    pub(in crate::tui) fn verified(&self, index: usize, id: Uuid) -> Option<Uuid> {
        let group = self.fragments.get(&id)?;
        (group.first..group.end)
            .contains(&index)
            .then_some(group.answer)
    }
}

impl AppState {
    fn verified_reply(
        &mut self,
        first: usize,
        outcome: Option<&TurnOutcome>,
    ) -> Option<(Uuid, Vec<Uuid>)> {
        let (answer, fragments) = verified_answer(self.transcript.get(first..)?, outcome?)?;
        if !fragments.is_empty() {
            let group = Group {
                first,
                end: self.transcript.len(),
                answer,
            };
            for id in fragments.iter().copied().chain(std::iter::once(answer)) {
                self.reply_groups.fragments.insert(id, group);
            }
        }
        Some((answer, fragments))
    }

    pub(in crate::tui) fn begin_mini_turn(&mut self, job: u64, runner: &AgentRunner) {
        self.begin_rate(job, runner);
        self.mini_shell_review = false;
        self.mini_inspect = false;
        self.mini_turn = None;
        let config = runner.config();
        self.reply_groups.pending = None;
        if self.worker_parent.is_some()
            || self.session_id != Some(config.session_id)
            || self.workspace_root != config.workspace_root
        {
            return;
        }
        if self.mini_replay.is_none() {
            self.reply_groups.pending = Some(Window {
                session: config.session_id,
                workspace: config.workspace_root.clone(),
                job,
                epoch: self.transcript_epoch,
                first: self.transcript.len(),
            });
            return;
        }
        self.mini_turn = Some(Measurement {
            job,
            first_entry: self.transcript.len(),
            started: Instant::now(),
            session: config.session_id,
            workspace: config.workspace_root.clone(),
            epoch: self.transcript_epoch,
            mode: runner.mode(),
            model: config.model.id.clone(),
            adapter: match config.provider.name() {
                "anthropic" => Some("anthropic"),
                "openai_compat" => Some("openai_compat"),
                _ => None,
            },
            limit: config.model.context_window,
            reports: 0,
            latest: None,
            totals: Some(Totals::default()),
            finished: None,
        });
    }

    pub(in crate::tui) fn finish_mini_turn(&mut self, job: u64, outcome: Option<&TurnOutcome>) {
        self.finish_rate(job, outcome);
        if self
            .reply_groups
            .pending
            .as_ref()
            .is_some_and(|window| window.job == job)
        {
            if let Some(window) = self.reply_groups.pending.take() {
                if self.mini_replay.is_none()
                    && self.worker_parent.is_none()
                    && self.transcript_epoch == window.epoch
                    && self.session_id == Some(window.session)
                    && self.workspace_root == window.workspace
                    && outcome.is_some_and(|o| o.session_id == window.session)
                {
                    self.verified_reply(window.first, outcome);
                }
            }
            return;
        }
        if self.mini_turn.as_ref().is_none_or(|turn| turn.job != job) {
            return;
        }
        let Some(turn) = self.mini_turn.take() else {
            return;
        };
        if self.mini_replay.is_none()
            || self.worker_parent.is_some()
            || self.session_id != Some(turn.session)
            || self.workspace_root != turn.workspace
            || self.transcript_epoch != turn.epoch
            || outcome.is_some_and(|result| result.session_id != turn.session)
        {
            return;
        }
        let (reason, steps) = match outcome {
            Some(result) => (result.reason, Some(result.steps)),
            None => (
                TurnStopReason::Error,
                turn.finished
                    .and_then(|(count, reason)| (reason == TurnStopReason::Error).then_some(count)),
            ),
        };
        // When a provider omits usage, the bus drops a step, or the last
        // report cannot be tied to the actual persisted answer, omit usage.
        let totals = turn.totals.filter(|_| {
            outcome.is_some_and(|result| {
                turn.reports > 0
                    && result.steps == turn.reports
                    && result.final_message_id == turn.latest
                    && turn.finished == Some((result.steps, result.reason))
            })
        });
        let (answer, fragments) = self
            .verified_reply(turn.first_entry, outcome)
            .map_or_else(Default::default, |(id, fragments)| (Some(id), fragments));
        self.transcript
            .push(TranscriptEntry::TurnSummary(TurnSummary {
                id: Uuid::new_v4(),
                first_entry: turn.first_entry,
                answer,
                fragments,
                session: turn.session,
                epoch: turn.epoch,
                visible: self.view.show_turn_summary(),
                elapsed: turn.started.elapsed(),
                mode: turn.mode,
                limit: turn.limit,
                reason,
                steps,
                totals,
            }));
    }
}

/// A length continuation persists each fragment separately. Match the
/// actual final answer backwards within this turn, never by adjacency,
/// text similarity, or the wording of a synthetic continuation prompt.
fn verified_answer(
    entries: &[TranscriptEntry],
    outcome: &TurnOutcome,
) -> Option<(Uuid, Vec<Uuid>)> {
    if outcome.reason != TurnStopReason::Completed {
        return None;
    }
    let last = outcome.final_message_id?;
    let mut remaining = outcome.final_text.as_deref()?;
    if remaining.is_empty() {
        return None;
    }
    let mut ids = Vec::new();
    for entry in entries.iter().rev() {
        if remaining.is_empty() {
            break;
        }
        match entry {
            TranscriptEntry::Assistant { message_id, text } if !text.is_empty() => {
                if ids.is_empty() && *message_id != last {
                    return None;
                }
                let Some(rest) = remaining.strip_suffix(text.as_str()) else {
                    // A display-only transformation may make a single
                    // fragment unmatchable. Never merge it with a neighbor.
                    return ids.is_empty().then_some((last, Vec::new()));
                };
                remaining = rest;
                if ids.last() != Some(message_id) {
                    ids.push(*message_id);
                }
            }
            TranscriptEntry::Tool(_) | TranscriptEntry::Compaction { .. } => return None,
            _ => {}
        }
    }
    if !remaining.is_empty() || ids.is_empty() {
        return None;
    }
    if entries.iter().any(|entry| {
        matches!(entry,TranscriptEntry::Tool(card)
        if card.message_id.is_some_and(|id|ids.contains(&id)))
    }) {
        return None;
    }
    ids.remove(0);
    Some((last, ids))
}

#[cfg(test)]
mod tests;
