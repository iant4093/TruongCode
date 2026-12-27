//! Display receipts for the private transcript. Build only from the
//! loaded rows, without loading older history or retaining any prompt text.
use super::{adapter, context_tokens, AppState, Report};
use crate::tui::{display::TurnTokens, state::TranscriptEntry};
use std::collections::{HashMap, HashSet, VecDeque};
use uuid::Uuid;

const SHOWN_STEPS: usize = 12;

#[derive(Clone, Copy)]
pub(in crate::tui) struct Reading {
    pub input: u64,
    pub output: u64,
    pub cached: Option<u64>,
}

impl Reading {
    fn from_report(report: &Report) -> Option<Self> {
        let usage = report.usage;
        let profile = report.profile.as_ref()?;
        // OpenAI includes cache reads in reported input. Anthropic
        // reports disjoint counts. Never sum the raw buckets blindly.
        let total = context_tokens(adapter(profile.kind), usage);
        if total == 0 {
            return None;
        }
        let output = u64::from(usage.output_tokens);
        let input = total.checked_sub(output)?;
        let read = u64::from(usage.cache_read_tokens);
        let valid = read + u64::from(usage.cache_write_tokens) <= input;
        Some(Self {
            input,
            output,
            cached: valid.then_some(read),
        })
    }

    pub(in crate::tui) fn hit(self) -> Option<String> {
        let read = self.cached?;
        if self.input == 0 {
            return None;
        }
        let tenths = (read * 1000 + self.input / 2) / self.input;
        Some(if read > 0 && tenths == 0 {
            "<0.1%".to_owned()
        } else if read < self.input && tenths == 1000 {
            ">99.9%".to_owned()
        } else {
            format!("{}.{}%", tenths / 10, tenths % 10)
        })
    }
}

#[derive(Default)]
pub(in crate::tui) struct Turn {
    pub total: u64,
    pub count: usize,
    pub partial: bool,
    pub recent: VecDeque<Reading>,
    pub rate: Option<String>,
}

impl Turn {
    fn push(&mut self, report: Option<&Report>, detailed: bool) {
        let Some(reading) = report.and_then(Reading::from_report) else {
            self.partial = true;
            return;
        };
        self.count += 1;
        self.total = self.total.saturating_add(reading.input + reading.output);
        let keep = if detailed { SHOWN_STEPS } else { 1 };
        if self.recent.len() == keep {
            self.recent.pop_front();
        }
        self.recent.push_back(reading);
    }
}

#[derive(Default)]
struct Group {
    last: Option<(usize, Uuid)>,
    seen: HashSet<Uuid>,
    turn: Turn,
}

impl Group {
    fn finish(self, state: &AppState, rows: &mut HashMap<usize, Turn>) {
        let Some((row, last)) = self.last else {
            return;
        };
        let mut turn = self.turn;
        if turn.count == 0 {
            return;
        }
        if state.reading().is_some_and(|(_, step)| step.id == last) {
            turn.rate = state.output_rate();
        }
        rows.insert(row, turn);
    }
}

/// A prompt is required. In particular, a replay window can start in
/// the middle of a reply and must not present its tail as a whole turn.
pub(in crate::tui) fn by_reply(state: &AppState) -> HashMap<usize, Turn> {
    let mut rows = HashMap::new();
    if state.view.turn_tokens == TurnTokens::Enabled(false)
        || state.quiet_mini()
        || state.session_id.is_none()
        || state.worker_parent.is_some()
        || state.usage.reports.is_empty()
    {
        return rows;
    }
    let mut group: Option<Group> = None;
    let mut counted = HashSet::new();
    let detailed = state.view.turn_tokens == TurnTokens::Verbose;
    for (index, entry) in state.transcript.iter().enumerate() {
        let id = match entry {
            TranscriptEntry::User { text } => {
                if let Some(prior) = group.take() {
                    prior.finish(state, &mut rows);
                }
                if !opencode_core::agent::starts_with_background_result(text) {
                    group = Some(Group::default());
                }
                continue;
            }
            TranscriptEntry::TurnSummary(_) => {
                if let Some(prior) = group.take() {
                    prior.finish(state, &mut rows);
                }
                continue;
            }
            TranscriptEntry::Compaction { .. } => {
                group = None;
                continue;
            }
            TranscriptEntry::Assistant { message_id, text } if !text.trim().is_empty() => {
                *message_id
            }
            TranscriptEntry::Tool(card) => {
                let Some(id) = card.message_id else {
                    continue;
                };
                id
            }
            _ => continue,
        };
        let Some(current) = group.as_mut() else {
            continue;
        };
        // One assistant can alternate text, tools and more text. Anchor
        // once at its last answer row. A pending tool alone isn't a reply.
        current.last = matches!(entry, TranscriptEntry::Assistant { .. }).then_some((index, id));
        if !current.seen.insert(id) {
            continue;
        }
        if id.is_nil() || !counted.insert(id) {
            current.turn.partial = true;
            continue;
        }
        current.turn.push(state.usage.reports.get(&id), detailed);
    }
    if let Some(current) = group.filter(|_| !state.busy && !state.cancelling) {
        current.finish(state, &mut rows);
    }
    rows
}
