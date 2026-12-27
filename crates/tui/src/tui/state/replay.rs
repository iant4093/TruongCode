//! Reconcile durable rows with live notifications without replacing the
//! interactive transcript, drafts, tool selections, or permission owners.

use super::{AppState, TranscriptEntry};
use opencode_core::{AgentEvent, Message, MessagePart, Role};

impl AppState {
    pub(super) fn already_restored(&self, event: &AgentEvent) -> bool {
        match event {
            AgentEvent::TextDelta { message_id, .. }
            | AgentEvent::ReasoningDelta { message_id, .. }
            | AgentEvent::ContextEstimated { message_id, .. }
            | AgentEvent::ProviderRetry { message_id, .. }
            | AgentEvent::ToolInputProgress { message_id, .. }
            | AgentEvent::ToolCallStarted { message_id, .. }
            | AgentEvent::ExternalPrompt { message_id, .. }
            | AgentEvent::SteerInjected { message_id, .. } => {
                self.restored_rows.contains(message_id)
            }
            AgentEvent::ContextCompacted {
                compacted_up_to_message_id,
                ..
            } => self.usage.has_compaction(*compacted_up_to_message_id),
            // A loaded tool card can still receive its completion.
            _ => false,
        }
    }

    /// The runner may return text assembled from multiple continued answers.
    /// Only repair the persisted final message, whose identity we can prove.
    pub(in crate::tui) fn repair_lagged_text(&mut self, message: &Message, answer: Option<&str>) {
        if self.session_id != Some(message.session_id)
            || message.role != Role::Assistant
            || self.restored_rows.contains(&message.id)
            || message.parts.iter().any(|part| {
                matches!(
                    part,
                    MessagePart::ToolCall { .. }
                        | MessagePart::ToolResult { .. }
                        | MessagePart::Compaction { .. }
                )
            })
        {
            return;
        }
        let durable: String = message
            .parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if durable.is_empty() || !answer.is_some_and(|answer| answer.ends_with(&durable)) {
            return;
        }
        // A lag warning or reasoning block can separate two valid pieces of
        // one reply. Refill the gaps in place. Never replace conflicting text
        // or remove an entry that another part of the UI refers to by index.
        let mut spans = Vec::new();
        let mut cursor = 0;
        for (index, entry) in self.transcript.iter().enumerate() {
            let TranscriptEntry::Assistant { message_id, text } = entry else {
                continue;
            };
            if *message_id != message.id {
                continue;
            }
            let start = cursor;
            for c in text.chars() {
                let Some(offset) = durable[cursor..].find(c) else {
                    return;
                };
                cursor += offset + c.len_utf8();
            }
            spans.push((index, start, cursor));
        }
        self.restored_rows.insert(message.id);
        if let Some((_, _, end)) = spans.last_mut() {
            *end = durable.len();
            for (index, start, end) in spans {
                if let TranscriptEntry::Assistant { text, .. } = &mut self.transcript[index] {
                    text.clear();
                    text.push_str(&durable[start..end]);
                }
            }
        } else {
            self.transcript.push(TranscriptEntry::Assistant {
                message_id: message.id,
                text: durable,
            });
        }
    }
}
