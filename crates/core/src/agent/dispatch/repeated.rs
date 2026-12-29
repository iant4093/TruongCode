//! A batch is one decision. A successful or changed sibling must be free to
//! change the outcome of its neighbours on the next attempt.

use std::collections::HashSet;

use serde_json::Value;
use uuid::Uuid;

use crate::agent::{call::CallArguments, MAX_TOOL_CALLS_PER_STEP, MAX_TOOL_IDENTITY_BYTES};
use crate::{Message, MessagePart, Role};

use super::ParsedCall;

fn eligible(call: &ParsedCall) -> bool {
    let CallArguments::Parsed(Value::Object(args)) = &call.arguments else {
        // Malformed and absent arguments can share a null history value.
        return false;
    };
    let name = call.name.as_str();
    valid(name)
        && !matches!(
            name,
            "bash_wait"
                | "bash_output"
                | "wait"
                | "status"
                | "poll"
                | "list"
                | "session_control"
                | "request_secret"
        )
        && !matches!(
            args.get("action").and_then(Value::as_str),
            Some("poll" | "wait" | "status" | "list" | "models")
        )
}

fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_TOOL_IDENTITY_BYTES
        && id.trim() == id
        && !id.contains(char::is_control)
}

/// Compare the three immediately preceding pairs and the just-recorded
/// request. A prompt, continuation or checkpoint breaks their adjacency.
pub(super) fn batch(
    history: &[Message],
    calls: &[ParsedCall],
    session: Uuid,
    assistant: Uuid,
) -> bool {
    let Some(rows) = history.last_chunk::<7>() else {
        return false;
    };
    let mut messages = HashSet::new();
    if !(2..=MAX_TOOL_CALLS_PER_STEP).contains(&calls.len())
        || session.is_nil()
        || rows[6].id != assistant
        || rows
            .iter()
            .any(|row| row.session_id != session || row.id.is_nil() || !messages.insert(row.id))
        || !calls.iter().all(eligible)
    {
        return false;
    }
    // Providers may restart their ID sequence on each assistant message.
    // Match each unique call only to its immediately following result block.
    let mut ids = HashSet::new();
    for pair in rows.chunks(2) {
        ids.clear();
        let request = &pair[0];
        let results = pair.get(1);
        if request.role != Role::Assistant
            || results.is_some_and(|row| row.role != Role::Tool || row.parts.len() != calls.len())
        {
            return false;
        }
        let mut index = 0;
        for (part_index, part) in request.parts.iter().enumerate() {
            match part {
                MessagePart::Text { .. }
                | MessagePart::Reasoning {
                    signature: None, ..
                } => continue,
                MessagePart::StepMeta { .. } if part_index + 1 == request.parts.len() => break,
                MessagePart::ToolCall {
                    call_id,
                    name,
                    arguments,
                } => {
                    let Some(call) = calls.get(index) else {
                        return false;
                    };
                    if !valid(call_id)
                        || !ids.insert(call_id)
                        || &call.name != name
                        || !matches!(&call.arguments, CallArguments::Parsed(value) if value == arguments)
                    {
                        return false;
                    }
                    match results {
                        Some(row)
                            if matches!(&row.parts[index], MessagePart::ToolResult {
                            call_id: id, name: tool, is_error: true, cancelled: false, ..
                        } if id == call_id && tool == name) => {}
                        None if &call.call_id == call_id => {}
                        _ => return false,
                    }
                    index += 1;
                }
                _ => return false,
            }
        }
        if index != calls.len() {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(name: &str, args: Value) -> (Vec<Message>, Vec<ParsedCall>) {
        let session = Uuid::new_v4();
        let mut rows = Vec::new();
        let mut calls = Vec::new();
        for step in 0..4 {
            calls.clear();
            let mut request = vec![MessagePart::text("trying")];
            let mut results = Vec::new();
            for (index, (tool, value)) in [(name, args.clone()), ("read", json!({"path":"b"}))]
                .into_iter()
                .enumerate()
            {
                let id = format!("call-{step}-{index}");
                request.push(MessagePart::tool_call(&id, tool, value.clone()));
                results.push(MessagePart::tool_result(&id, tool, "failed", true, false));
                calls.push(ParsedCall {
                    call_id: id,
                    name: tool.to_owned(),
                    arguments: CallArguments::Parsed(value),
                });
            }
            request.push(MessagePart::step_meta("sample", 1, 1, 0, 0, 0.0));
            rows.push(Message::new(session, Role::Assistant, request, step));
            if step != 3 {
                rows.push(Message::new(session, Role::Tool, results, step));
            }
        }
        (rows, calls)
    }

    #[test]
    fn only_complete_ordered_failures_owned_by_the_current_request_count() {
        let (rows, calls) = fixture("write", json!({"path":"a"}));
        let session = rows[0].session_id;
        let current = rows[6].id;
        let matches = |rows: &[Message], calls: &[ParsedCall]| batch(rows, calls, session, current);
        assert!(matches(&rows, &calls));
        assert!(!batch(&rows, &calls, session, Uuid::new_v4()));
        assert!(!matches(&rows[1..], &calls));
        let rejects = |edit: fn(&mut [Message])| {
            let mut changed = rows.clone();
            edit(&mut changed);
            assert!(!matches(&changed, &calls));
        };
        rejects(|r| r[3].session_id = Uuid::new_v4());
        rejects(|r| r[4].id = r[2].id);
        rejects(|r| r[1].role = Role::User);
        rejects(|r| r[5].parts.truncate(1));
        rejects(|r| r[3].parts.swap(0, 1));
        rejects(|r| r[3].parts[0] = r[1].parts[0].clone());
        rejects(|r| {
            r[2].parts.swap(1, 2);
            r[3].parts.swap(0, 1);
        });
        rejects(|r| r[2].parts[0] = MessagePart::compaction("summary", Uuid::new_v4()));
        rejects(|r| {
            r[6].parts[0] = MessagePart::ProviderReplay(crate::message::ProviderReplay {
                provider: "openai_responses".into(),
                data: json!({}),
            })
        });
        rejects(|r| {
            r[5].parts[0] = MessagePart::cancelled_tool_result("call-2-0", "write", "stopped")
        });
        rejects(|r| {
            r[3].parts[1] = MessagePart::tool_result("call-1-1", "read", "failed", false, false)
        });
        rejects(|r| {
            r[5].parts[0] = MessagePart::tool_result("call-2-0", "read", "failed", true, false)
        });
        rejects(|r| {
            r[0].parts[2] = MessagePart::tool_call("call-0-0", "read", json!({"path":"b"}));
            r[1].parts[1] = MessagePart::tool_result("call-0-0", "read", "failed", true, false);
        });
        let mut changed = calls.clone();
        changed[0].call_id = "other".into();
        assert!(!matches(&rows, &changed));
        let mut changed = calls;
        changed[0].arguments = CallArguments::Invalid {
            error: "malformed".into(),
        };
        assert!(!matches(&rows, &changed));
    }

    #[test]
    fn polling_and_unverifiable_arguments_never_suppress_the_batch() {
        for (name, args) in [
            ("bash_wait", json!({})),
            ("bash_output", json!({})),
            ("list", json!({})),
            ("subagent", json!({"action":"wait"})),
            ("subagent", json!({"action":"list"})),
            ("worker", json!({"action":"poll"})),
            ("worker", json!({"action":"status"})),
            ("session_control", json!({"action":"create"})),
            ("write", Value::Null),
            ("write", json!([])),
            ("", json!({})),
        ] {
            let (rows, calls) = fixture(name, args);
            assert!(!batch(&rows, &calls, rows[0].session_id, rows[6].id));
        }
    }
}
