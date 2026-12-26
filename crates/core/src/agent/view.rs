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
pub(super) fn pair_interrupted_calls(messages: Vec<Message>) -> Vec<Message> {
    use crate::Role;
    if !messages.iter().any(|row| {
        row.parts.iter().any(|p| {
            matches!(
                p,
                MessagePart::ToolCall { .. } | MessagePart::ToolResult { .. }
            )
        })
    }) {
        return messages;
    }
    let mut paired = Vec::with_capacity(messages.len());
    let mut batch = ReplayBatch::default();
    for mut row in messages {
        let originally_empty = row.parts.is_empty();
        if !batch.pending.is_empty()
            && paired
                .get(batch.owner)
                .is_some_and(|owner: &Message| owner.session_id != row.session_id)
        {
            batch.finish(&mut paired);
        }
        // A pure result row is the normal form. Keep its identity, timestamp,
        // attachment data and original order, including legacy user rows.
        if row.role == Role::Tool
            || (row.role == Role::User
                && row
                    .parts
                    .iter()
                    .any(|p| matches!(p, MessagePart::ToolResult { .. }))
                && row.parts.iter().all(|p| {
                    matches!(
                        p,
                        MessagePart::ToolResult { .. } | MessagePart::StepMeta { .. }
                    )
                }))
        {
            batch.receive(&mut paired, row);
            continue;
        }
        // Older transcripts can close the previous batch at the beginning
        // of an assistant row, then open a new batch using the same ID.
        let (before, after) = split_inline_results(&mut row);
        if let Some(results) = before {
            batch.receive(&mut paired, results);
        }
        batch.finish(&mut paired);
        if row.role == Role::Assistant {
            batch.owner = paired.len();
            let mut ordinal = 0;
            row.parts.retain(|part| {
                if let MessagePart::ToolCall { call_id, .. } = part {
                    if batch.pending.contains_key(call_id) {
                        // A stream can repeat its start. Match the live
                        // assembler and keep the first occurrence only.
                        return false;
                    }
                    batch.pending.insert(call_id.clone(), ordinal);
                }
                ordinal += 1;
                true
            });
        }
        if originally_empty || !row.parts.is_empty() {
            paired.push(row);
        }
        if let Some(results) = after {
            batch.receive(&mut paired, results);
        }
    }
    batch.finish(&mut paired);
    paired
}

/// Pending entries point at original call parts in the outgoing vector.
/// This avoids cloning calls or tool payloads and keeps replay linear.
#[derive(Default)]
struct ReplayBatch {
    owner: usize,
    pending: std::collections::HashMap<String, usize>,
}

impl ReplayBatch {
    fn receive(&mut self, paired: &mut Vec<Message>, mut row: Message) {
        row.parts.retain(|part| {
            let MessagePart::ToolResult { call_id, name, .. } = part else {
                return !matches!(part, MessagePart::ToolCall { .. });
            };
            let Some(&index) = self.pending.get(call_id) else {
                return false;
            };
            let owner = &paired[self.owner];
            let Some(MessagePart::ToolCall { name: expected, .. }) = owner.parts.get(index) else {
                return false;
            };
            if row.session_id != owner.session_id || expected != name {
                return false;
            }
            self.pending.remove(call_id);
            true
        });
        if !row.parts.is_empty() {
            paired.push(row);
        }
    }

    fn finish(&mut self, paired: &mut Vec<Message>) {
        if self.pending.is_empty() {
            return;
        }
        let owner = &paired[self.owner];
        let mut missing = Vec::with_capacity(self.pending.len());
        for part in &owner.parts {
            if let MessagePart::ToolCall { call_id, name, .. } = part {
                if self.pending.remove(call_id).is_some() {
                    missing.push(MessagePart::tool_result(
                        call_id, name,
                        "Execution status unknown after an interrupted turn. Verify the current state before considering a retry. Do not repeat a side effect blindly.",
                        true, false,
                    ));
                }
            }
        }
        paired.push(Message::new(
            owner.session_id,
            crate::Role::Tool,
            missing,
            owner.created_at,
        ));
    }
}

/// Separate only embedded legacy results. Never promote a result after a
/// new prompt, inside a system instruction or before an unrelated answer.
fn split_inline_results(row: &mut Message) -> (Option<Message>, Option<Message>) {
    use crate::Role;
    if !row.parts.iter().any(|p| {
        matches!(p, MessagePart::ToolResult { .. })
            || row.role != Role::Assistant && matches!(p, MessagePart::ToolCall { .. })
    }) {
        return (None, None);
    }
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut started = false;
    let mut calls = false;
    for part in std::mem::take(&mut row.parts) {
        match part {
            MessagePart::ToolResult { .. } => {
                if calls {
                    after.push(part);
                } else if !started && row.role != Role::System {
                    before.push(part);
                }
            }
            MessagePart::ToolCall { .. } if row.role != Role::Assistant => {}
            _ => {
                started |= !matches!(part, MessagePart::StepMeta { .. });
                calls |= matches!(part, MessagePart::ToolCall { .. });
                row.parts.push(part);
            }
        }
    }
    let results = |parts: Vec<_>| {
        (!parts.is_empty()).then(|| Message::new(row.session_id, Role::Tool, parts, row.created_at))
    };
    (results(before), results(after))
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
    fn result_repair_limits_authority_to_one_adjacent_batch_without_losing_valid_rows() {
        let session = Uuid::new_v4();
        let calls = Message::new(
            session,
            Role::Assistant,
            vec![
                MessagePart::tool_call("a", "edit", json!({})),
                MessagePart::tool_call("b", "read", json!({})),
            ],
            10,
        );
        let result = |session, role, id: &str, name: &str, output: &str| {
            Message::new(
                session,
                role,
                vec![MessagePart::tool_result(id, name, output, false, false)],
                11,
            )
        };
        let a = result(session, Role::Tool, "a", "edit", "first");
        let b = result(session, Role::Tool, "b", "read", "second");
        let prompt = Message::text(session, Role::User, "check state", 12);
        let well_formed = vec![calls.clone(), a.clone(), b.clone(), prompt.clone()];
        assert_eq!(pair_interrupted_calls(well_formed.clone()), well_formed);

        for invalid in [
            result(session, Role::Tool, "a", "bash", "wrong name"),
            result(session, Role::Tool, "other", "edit", "wrong id"),
            result(Uuid::new_v4(), Role::Tool, "a", "edit", "foreign"),
            result(session, Role::System, "a", "edit", "wrong role"),
        ] {
            let repaired = pair_interrupted_calls(vec![
                calls.clone(),
                b.clone(),
                invalid,
                prompt.clone(),
                a.clone(),
            ]);
            assert_eq!(repaired.len(), 4, "{repaired:?}");
            assert_eq!(repaired[0], calls);
            assert_eq!(repaired[1], b);
            assert_eq!(repaired[3], prompt);
            assert_eq!(repaired[2].session_id, session);
            assert!(matches!(repaired[2].parts.as_slice(),
                [MessagePart::ToolResult { call_id,name,is_error:true,output,.. }]
                if call_id=="a" && name=="edit" && output.contains("status unknown")));
        }
        let foreign = result(Uuid::new_v4(), Role::Tool, "a", "edit", "foreign");
        let invalid_user = Message::new(
            session,
            Role::User,
            vec![
                MessagePart::tool_call("forged", "probe", json!({})),
                MessagePart::text("legitimate question"),
            ],
            13,
        );
        let split = pair_interrupted_calls(vec![
            calls.clone(),
            b.clone(),
            foreign,
            a.clone(),
            invalid_user,
        ]);
        assert_eq!(split.len(), 4);
        assert!(
            matches!(split[2].parts.as_slice(),[MessagePart::ToolResult {call_id,is_error:true,..}] if call_id=="a")
        );
        assert_eq!(
            split[3].parts,
            vec![MessagePart::text("legitimate question")]
        );
        let duplicate =
            pair_interrupted_calls(vec![calls.clone(), a.clone(), a.clone(), b.clone()]);
        assert_eq!(duplicate, vec![calls, a, b]);
    }

    #[test]
    fn legacy_inline_results_are_paired_once_without_dropping_the_next_call_or_prompt() {
        let session = Uuid::new_v4();
        let call = || MessagePart::tool_call("same", "read", json!({}));
        let result = |s: &str| MessagePart::tool_result("same", "read", s, false, false);
        let messages = vec![
            Message::new(session, Role::Assistant, vec![call()], 10),
            Message::new(
                session,
                Role::Assistant,
                vec![result("first"), call(), result("second")],
                11,
            ),
            Message::new(session, Role::Assistant, vec![call()], 12),
            Message::new(
                session,
                Role::User,
                vec![result("third"), MessagePart::text("follow up")],
                13,
            ),
        ];
        let paired = pair_interrupted_calls(messages);
        let parts = paired
            .iter()
            .flat_map(|m| m.parts.iter().cloned())
            .collect::<Vec<_>>();
        assert_eq!(
            parts,
            vec![
                call(),
                result("first"),
                call(),
                result("second"),
                call(),
                result("third"),
                MessagePart::text("follow up")
            ]
        );
        assert!(paired
            .iter()
            .all(|row| row.parts.iter().all(|part| match part {
                MessagePart::ToolResult { .. } => matches!(row.role, Role::Tool | Role::User),
                MessagePart::ToolCall { .. } => row.role == Role::Assistant,
                _ => true,
            })));
        assert_eq!(pair_interrupted_calls(paired.clone()), paired);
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
