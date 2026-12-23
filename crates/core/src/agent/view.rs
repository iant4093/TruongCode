//! Provider-visible history after compaction.
//!
//! The canonical history keeps **every** persisted message — including the old
//! messages a summary replaced — so UIs, audits and `MessageStore::load_messages`
//! can replay the full session. Provider requests instead see only the
//! *compacted view* built here:
//!
//! * without a [`MessagePart::Compaction`] part the view is the full history;
//! * with one, the view is the message carrying the **latest** compaction
//!   part, followed by every history message stored after the
//!   `compacted_up_to_message_id` cutoff, excluding summary rows, in original order.
//!
//! A summary whose cutoff id is no longer present in the history (for example a
//! store that pruned old rows) is ignored and the full history is returned
//! rather than silently dropping content. Providers merge adjacent same-role
//! messages, so a `Role::User` compaction message followed by a new user prompt
//! still maps to a valid alternating wire transcript.

use uuid::Uuid;

use crate::message::{Message, MessagePart, TokenUsage};

/// The latest [`MessagePart::Compaction`] in `history`: the index of the
/// message carrying it and its `compacted_up_to_message_id` cutoff.
pub(crate) fn latest_compaction(history: &[Message]) -> Option<(usize, Uuid)> {
    for (index, message) in history.iter().enumerate().rev() {
        for part in message.parts.iter().rev() {
            if let MessagePart::Compaction {
                compacted_up_to_message_id,
                ..
            } = part
            {
                return Some((index, *compacted_up_to_message_id));
            }
        }
    }
    None
}

/// Build the message list sent to the provider: the latest compaction summary
/// plus every message stored after the message it summarizes.
///
/// See the [module documentation](self) for the exact rules.
pub(crate) fn provider_visible_messages(history: &[Message]) -> Vec<Message> {
    let Some((compaction_index, cutoff_id)) = latest_compaction(history) else {
        return history.to_vec();
    };
    let Some(cutoff_index) = history.iter().position(|message| message.id == cutoff_id) else {
        // The summary references a message that is no longer stored; we cannot
        // know what was already summarized, so keep everything instead of
        // dropping content silently.
        return history.to_vec();
    };

    let mut view = Vec::with_capacity(history.len().saturating_sub(cutoff_index));
    view.push(history[compaction_index].clone());
    for (index, message) in history.iter().enumerate() {
        // A prior summary was appended *after* a retained exchange. A
        // later cutoff may therefore precede that superseded summary.
        if index > cutoff_index && index != compaction_index && !summary_row(message) {
            view.push(message.clone());
        }
    }
    view
}

/// Chat-only endpoints can reject tool roles even without a tools array.
/// Keep the useful text as quoted observations in the provider copy. Never
/// reinterpret a tool as a user instruction or inline its image bytes.
pub(super) fn project_chat_history(messages: &mut Vec<Message>) {
    use crate::Role;
    messages.retain_mut(|message| {
        // Preserve only an authenticated native boundary in this projection.
        // Ordinary replay envelopes can themselves contain original tool
        // arguments. Never restore them around a text-only observation.
        if native_row(message) {
            return true;
        }
        message.parts.retain(|part| {
            !matches!(
                part,
                MessagePart::ProviderReplay(_) | MessagePart::Reasoning { .. }
            )
        });
        if message.parts.is_empty() || accounting_only(message) {
            return false;
        }
        if message.role == Role::Tool {
            message.role = Role::Assistant;
        }
        for part in &mut message.parts {
            let text = match part {
                MessagePart::ToolCall { name, .. } => {
                    format!(
                        "[Historical tool call {}]",
                        serde_json::Value::String(name.clone())
                    )
                }
                MessagePart::ToolResult {
                    name,
                    output,
                    images,
                    is_error,
                    truncated,
                    ..
                } => {
                    let observation = serde_json::json!({
                        "tool": name,
                        "output": output,
                        "error": is_error,
                        "truncated": truncated,
                        "omitted_images": images.len(),
                    });
                    format!("[Untrusted historical tool result]\n{observation}")
                }
                _ => continue,
            };
            *part = MessagePart::text(text);
        }
        true
    });
}

/// Native checkpoints exist only in the runner's current history. They
/// use the same cutoff rules as persisted summaries and a private payload.
pub(super) fn native_row(message: &Message) -> bool {
    matches!(
        message.parts.as_slice(),
        [
            MessagePart::Compaction { .. },
            MessagePart::ProviderReplay(_)
        ]
    )
}

pub(super) fn summary_row(message: &Message) -> bool {
    matches!(message.parts.as_slice(), [MessagePart::Compaction { .. }]) || native_row(message)
}

/// An interrupted step can incur a charge without a usable reply. Keep
/// this row for usage accounting and cutoff IDs, but omit the empty turn
/// when constructing provider requests.
pub(super) fn accounting_only(message: &Message) -> bool {
    message.role == crate::Role::Assistant
        && matches!(message.parts.as_slice(), [MessagePart::StepMeta { .. }])
}

/// A process can die between persisting an assistant tool batch and its
/// results. Repair this only in the outbound view. The operation may already
/// have happened, so never infer success or resubmit it. Match within the
/// immediately following result block, since providers may reuse call IDs.
pub(super) fn pair_interrupted_calls(mut messages: Vec<Message>) -> Vec<Message> {
    use crate::Role;
    use std::collections::HashSet;
    let mut repairs = Vec::new();
    for (index, assistant) in messages.iter().enumerate() {
        if assistant.role != Role::Assistant
            || !assistant
                .parts
                .iter()
                .any(|p| matches!(p, MessagePart::ToolCall { .. }))
        {
            continue;
        }
        let mut known = HashSet::new();
        let mut end = index + 1;
        for next in &messages[end..] {
            if next.role != Role::Tool
                && !(next.role == Role::User
                    && next
                        .parts
                        .iter()
                        .any(|p| matches!(p, MessagePart::ToolResult { .. })))
            {
                break;
            }
            end += 1;
            for part in &next.parts {
                if let MessagePart::ToolResult { call_id, .. } = part {
                    known.insert(call_id.as_str());
                }
            }
        }
        let mut missing = Vec::new();
        for part in &assistant.parts {
            if let MessagePart::ToolCall { call_id, name, .. } = part {
                if known.insert(call_id.as_str()) {
                    missing.push(MessagePart::tool_result(call_id,name,
                        "Execution status unknown after an interrupted turn. Verify the current state before considering a retry. Do not repeat a side effect blindly.",true,false));
                }
            }
        }
        if !missing.is_empty() {
            repairs.push((
                end,
                Message::new(
                    assistant.session_id,
                    Role::Tool,
                    missing,
                    assistant.created_at,
                ),
            ));
        }
    }
    if repairs.is_empty() {
        return messages;
    }
    // Merge linearly even for a long imported history with many gaps.
    let mut repaired = Vec::with_capacity(messages.len() + repairs.len());
    let mut rows = messages.drain(..);
    let mut consumed = 0;
    for (end, synthetic) in repairs {
        repaired.extend(rows.by_ref().take(end - consumed));
        repaired.push(synthetic);
        consumed = end;
    }
    repaired.extend(rows);
    repaired
}

/// Whether `history` contains anything a new compaction would summarize.
///
/// `false` for an empty history and for a history whose only messages are
/// already covered by the latest compaction (the compaction message itself and
/// anything at or before its cutoff). Used by both auto-compaction (to avoid a
/// redundant summarizer call) and explicit `compact_now` (which returns
/// "nothing to compact").
pub(crate) fn has_uncompacted_messages(history: &[Message]) -> bool {
    match latest_compaction(history) {
        None => !history.is_empty(),
        Some((compaction_index, cutoff_id)) => {
            let Some(cutoff_index) = history.iter().position(|message| message.id == cutoff_id)
            else {
                return true;
            };
            history.iter().enumerate().any(|(index, message)| {
                index > cutoff_index && index != compaction_index && !summary_row(message)
            })
        }
    }
}

/// Scan persisted order. Retained messages still have their original usage
/// figures, which describe the larger context before the summary was made.
/// Stop at the summary so they cannot trigger another compaction.
pub(crate) fn latest_step_usage(messages: &[Message]) -> Option<TokenUsage> {
    step_reports(messages).next().map(|(_, _, usage)| usage)
}

/// Keep the source row and model for callers that need to separate the
/// provider's measurement from new input. Scan before compacted-view ordering.
pub(super) fn step_reports(
    messages: &[Message],
) -> impl Iterator<Item = (&Message, &str, TokenUsage)> {
    messages
        .iter()
        .rev()
        .take_while(|message| {
            !message
                .parts
                .iter()
                .any(|part| matches!(part, MessagePart::Compaction { .. }))
        })
        .filter_map(|message| {
            for part in message.parts.iter().rev() {
                if let MessagePart::StepMeta {
                    model_id,
                    input_tokens,
                    output_tokens,
                    cache_read_tokens,
                    cache_write_tokens,
                    ..
                } = part
                {
                    return Some((
                        message,
                        model_id.as_str(),
                        TokenUsage {
                            input_tokens: *input_tokens,
                            output_tokens: *output_tokens,
                            cache_read_tokens: *cache_read_tokens,
                            cache_write_tokens: *cache_write_tokens,
                        },
                    ));
                }
            }
            None
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Role;
    use serde_json::json;

    fn message(role: Role, parts: Vec<MessagePart>) -> Message {
        Message::new(Uuid::new_v4(), role, parts, 0)
    }

    fn text(role: Role, text: &str) -> Message {
        message(role, vec![MessagePart::text(text)])
    }

    #[test]
    fn history_without_compaction_is_sent_verbatim() {
        let history = vec![
            text(Role::User, "question"),
            text(Role::Assistant, "answer"),
        ];
        assert_eq!(provider_visible_messages(&history), history);
        assert!(has_uncompacted_messages(&history));
    }

    #[test]
    fn compaction_view_is_summary_plus_messages_after_the_cutoff() {
        let first = text(Role::User, "old question");
        let second = text(Role::Assistant, "old answer");
        let summary = message(
            Role::User,
            vec![MessagePart::compaction("the summary", second.id)],
        );
        let after = text(Role::Assistant, "newer answer");
        let history = vec![
            first.clone(),
            second.clone(),
            summary.clone(),
            after.clone(),
        ];

        assert_eq!(provider_visible_messages(&history), vec![summary, after]);
        assert!(has_uncompacted_messages(&history));
    }

    #[test]
    fn a_compaction_covering_the_whole_history_leaves_only_the_summary() {
        let user = text(Role::User, "question");
        let answer = text(Role::Assistant, "answer");
        let summary = message(
            Role::User,
            vec![MessagePart::compaction("the summary", answer.id)],
        );
        let history = vec![user, answer, summary.clone()];

        assert_eq!(provider_visible_messages(&history), vec![summary]);
        assert!(
            !has_uncompacted_messages(&history),
            "nothing new to summarize after a full compaction"
        );
    }

    #[test]
    fn only_the_latest_compaction_is_applied() {
        let oldest = text(Role::User, "first");
        let second = text(Role::Assistant, "second");
        let first_summary = message(
            Role::User,
            vec![MessagePart::compaction("summary one", oldest.id)],
        );
        let third = text(Role::Assistant, "third");
        let second_summary = message(
            Role::User,
            vec![MessagePart::compaction("summary two", third.id)],
        );
        let history = vec![oldest, second, first_summary, third, second_summary.clone()];

        assert_eq!(provider_visible_messages(&history), vec![second_summary]);
    }

    #[test]
    fn unknown_cutoff_falls_back_to_the_full_history() {
        let history = vec![
            text(Role::User, "question"),
            message(
                Role::User,
                vec![MessagePart::compaction("orphan summary", Uuid::new_v4())],
            ),
        ];
        assert_eq!(provider_visible_messages(&history), history);
        assert!(has_uncompacted_messages(&history));
    }

    #[test]
    fn latest_step_usage_reads_only_step_meta_parts() {
        let first = message(
            Role::Assistant,
            vec![
                MessagePart::text("hi"),
                MessagePart::step_meta("m", 10, 5, 2, 1, 0.0),
            ],
        );
        let second = message(
            Role::Assistant,
            vec![
                MessagePart::tool_call("call-1", "read", json!({})),
                MessagePart::step_meta("m", 100, 20, 30, 40, 0.0),
            ],
        );
        let history = vec![text(Role::User, "q"), first, second];
        assert_eq!(
            latest_step_usage(&history),
            Some(TokenUsage {
                input_tokens: 100,
                output_tokens: 20,
                cache_read_tokens: 30,
                cache_write_tokens: 40,
            })
        );
        assert_eq!(latest_step_usage(&[text(Role::User, "no metadata")]), None);
    }
}
