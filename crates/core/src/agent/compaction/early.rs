//! Optional preparation is scoped to one active primary turn. It neither
//! edits history nor schedules work for a later or idle conversation.

use super::{
    context_tokens, provider_visible_messages, summary_prefix, AgentRunner, CompactionBudget,
    CompactionTrigger, PreparedSummary, SummarizerStop,
};
use crate::agent::view::step_reports;
use crate::{Message, Role, TokenUsage};
use uuid::Uuid;

const MAX_LEAD: u64 = 60_000;
const MAX_TAIL_BYTES: usize = 48 * 1024;

pub(super) struct Boundary {
    first: Uuid,
    split: usize,
    keep: Uuid,
    max_bytes: usize,
}

fn measured(usage: TokenUsage) -> bool {
    usage.input_tokens != 0 || usage.cache_read_tokens != 0 || usage.cache_write_tokens != 0
}

fn near(trigger: u64, start: u64, used: u64) -> bool {
    let lead = MAX_LEAD.min(trigger.saturating_sub(start) / 2);
    used < trigger && used >= trigger - lead
}

impl AgentRunner {
    /// Start no earlier than halfway from the cycle's first measured
    /// prompt to its trigger. A lone usage spike, stale model measurement
    /// or missing input count cannot authorize another request.
    pub(in crate::agent) fn prepare_early_summary(
        &self,
        history: &[Message],
        budget: CompactionBudget,
        usage: TokenUsage,
    ) -> Option<PreparedSummary> {
        if !measured(usage) || self.is_cancelled() || self.native_compactor().is_some() {
            return None;
        }
        let config = self.config();
        let adapter = config.provider.name();
        let used = context_tokens(adapter, usage);
        let trigger = u64::from(budget.trigger_tokens);
        if used < trigger.saturating_sub(MAX_LEAD) || used >= trigger {
            return None;
        }
        let (_, previous) = history.split_last()?;
        let (_, _, first) = step_reports(previous)
            .filter(|(message, id, usage)| {
                message.role == Role::Assistant && *id == config.model.id && measured(*usage)
            })
            .last()?;
        let start = context_tokens(adapter, first);
        if !near(trigger, start, used) {
            return None;
        }

        let view = provider_visible_messages(history);
        let keep = self.compaction.keep_tokens;
        let mut split =
            summary_prefix(&view, CompactionTrigger::Automatic, budget.window, keep).len();
        if split == view.len() {
            if keep.is_some() {
                // A configured tail cannot fit. The open call must finish
                // before the entire turn can be included in a summary.
                return None;
            }
            // A long first turn can have many closed tool batches and no
            // second user row. Keep the latest assistant call and all its
            // results together. Never send an unfinished batch for summary.
            split = split.checked_sub(1)?;
            if view[split].role != Role::Assistant
                || view.get(split.checked_sub(1)?)?.role != Role::Tool
            {
                return None;
            }
        }
        // Conservatively cap serialized tail bytes. Oversized media,
        // another steer or a large result can invalidate the draft later.
        let boundary = Boundary {
            first: view.first()?.id,
            split,
            keep: view.get(split)?.id,
            max_bytes: MAX_TAIL_BYTES
                .min((trigger * 2 / 5) as usize)
                .min((budget.window / 8) as usize),
        };
        if !boundary.fits(&view) {
            return None;
        }
        PreparedSummary::start(self, view, split, Some(boundary))
    }
}

impl Boundary {
    fn fits(&self, view: &[Message]) -> bool {
        view.first().is_some_and(|m| m.id == self.first)
            && view.get(self.split).is_some_and(|m| m.id == self.keep)
            && serde_json::to_writer(
                vec![0_u8; self.max_bytes].as_mut_slice(),
                &view[self.split..],
            )
            .is_ok()
    }
}

impl PreparedSummary {
    pub(super) fn start(
        runner: &AgentRunner,
        mut view: Vec<Message>,
        split: usize,
        early: Option<Boundary>,
    ) -> Option<Self> {
        view.truncate(split);
        let cutoff = view.last()?.id;
        let runner = runner.clone();
        let task = tokio::spawn(async move { runner.summarize_prefix(&view).await });
        Some(Self {
            cutoff,
            early,
            task,
        })
    }

    /// Only the runner holding the turn lock can reach this point. Its
    /// history is append-only. Check both sides of the retained boundary
    /// and reevaluate the tail after all tool results have been persisted.
    pub(super) async fn resolve(
        mut self,
        view: &[Message],
        required: Uuid,
        exact: bool,
    ) -> Option<(Uuid, SummarizerStop)> {
        // A newly persisted tool result or steer can move the chosen cutoff.
        // Discard an early summary if it no longer honors explicit retention.
        if exact && self.cutoff != required {
            return None;
        }
        if let Some(boundary) = &self.early {
            let last = view.get(boundary.split.checked_sub(1)?)?;
            if last.id != self.cutoff || !boundary.fits(view) {
                return None;
            }
        } else if self.cutoff != required {
            return None;
        }
        let result = match (&mut self.task).await {
            Ok(stop) => stop,
            Err(_) => SummarizerStop::Failed("background compaction was interrupted".into()),
        };
        // A failed optional attempt never consumes the ordinary summary.
        // A failed mandatory attempt keeps the normal no-retry policy.
        if self.early.is_some() && matches!(result, SummarizerStop::Failed(_)) {
            return None;
        }
        Some((self.cutoff, result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_window_starts_halfway_to_the_trigger_with_a_fixed_lead_cap() {
        assert!(!near(100, 40, 69));
        assert!(near(100, 40, 70));
        assert!(!near(100, 40, 100));
        assert!(!near(100, 120, 99));
        assert!(!near(0, 0, 0));
        assert!(!near(1_000_000, 10, 939_999));
        assert!(near(1_000_000, 10, 940_000));
    }
}
