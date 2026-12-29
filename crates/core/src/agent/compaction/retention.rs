//! Optional recent context beside a summary. Retain the canonical
//! exchanges so signed thinking, tool pairing and media stay intact.
use crate::{Message, MessagePart, Role};

fn user(message: &Message) -> bool {
    message.role == Role::User
        && !message
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Compaction { .. }))
}

/// Walk backwards once. One token per row covers separators. Stop at a
/// user boundary and never cut between an assistant call and its results.
pub(super) fn prefix(view: &[Message], keep: u32) -> &[Message] {
    if keep == 0 {
        return view;
    }
    let mut left = u64::from(keep);
    let mut kept = view.len();
    let mut latest = None;
    for (index, message) in view.iter().enumerate().rev() {
        let size = crate::agent::budget::messages(std::slice::from_ref(message)).saturating_add(1);
        let Some(remaining) = left.checked_sub(size) else {
            break;
        };
        left = remaining;
        if user(message) {
            latest.get_or_insert(index);
            kept = index;
        }
    }
    if kept == view.len() {
        // An oversized latest exchange cannot be partially retained.
        return view;
    }
    if !view[..kept].iter().any(user) {
        // Everything fits or only the previous summary precedes the tail.
        // Preserve the latest exchange when there is older work to compact.
        kept = latest.unwrap_or(view.len());
        if !view[..kept].iter().any(user) {
            return view;
        }
    }
    &view[..kept]
}

/// A long tool loop can exhaust the window before the next user message.
/// Keep a suffix only when the entire latest exchange consists of ordinary
/// closed batches. Leave the prompt and at least one batch in the summary.
pub(super) fn batch_split(
    view: &[Message],
    session: uuid::Uuid,
    limit: usize,
    live: impl Fn(&str) -> bool,
) -> Option<usize> {
    let prompt = view.iter().rposition(|row| row.role == Role::User)?;
    let batches = &view[prompt + 1..];
    if batches.len() < 4 || !batches.len().is_multiple_of(2) || session.is_nil() {
        return None;
    }
    match view[prompt].parts.as_slice() {
        [MessagePart::Text { text }] if !text.trim().is_empty() => {}
        // A long turn can span more than one checkpoint.
        [MessagePart::Compaction {
            summary,
            compacted_up_to_message_id,
        }] if prompt == 0 && !summary.trim().is_empty() && !compacted_up_to_message_id.is_nil() => {
        }
        _ => return None,
    }
    if view
        .iter()
        .any(|row| row.session_id != session || row.id.is_nil())
    {
        return None;
    }
    let mut buffer = vec![0_u8; limit];
    let mut remaining = limit;
    let mut split = view.len();
    for (index, pair) in batches.chunks_exact(2).enumerate().rev() {
        if !closed(&pair[0], &pair[1], &live) {
            return None;
        }
        if index != 0 && remaining > 0 {
            let mut bytes = &mut buffer[..remaining];
            if serde_json::to_writer(&mut bytes, pair).is_ok() {
                // Joining two JSON arrays replaces "][" with one comma.
                remaining = bytes.len() + 1;
                split -= 2;
            } else {
                remaining = 0;
            }
        }
    }
    // Only retain IDs from the bounded suffix and its cutoff. A duplicate
    // would make restoration by ID pick an earlier row.
    let mut ids = std::collections::HashSet::new();
    if split == view.len()
        || view[split - 1..].iter().any(|row| !ids.insert(row.id))
        || view[..split - 1].iter().any(|row| ids.contains(&row.id))
    {
        return None;
    }
    Some(split)
}

fn closed(assistant: &Message, results: &Message, live: &impl Fn(&str) -> bool) -> bool {
    use crate::agent::{MAX_TOOL_CALLS_PER_STEP, MAX_TOOL_IDENTITY_BYTES};
    if assistant.role != Role::Assistant
        || results.role != Role::Tool
        || results.parts.is_empty()
        || results.parts.len() > MAX_TOOL_CALLS_PER_STEP
    {
        return false;
    }
    let mut pending = results.parts.iter();
    let mut ids = std::collections::HashSet::new();
    let valid = |s: &str| {
        s.len() <= MAX_TOOL_IDENTITY_BYTES && !s.trim().is_empty() && !s.contains(char::is_control)
    };
    for (index, part) in assistant.parts.iter().enumerate() {
        match part {
            MessagePart::Text { .. } => {}
            MessagePart::StepMeta { .. } if index + 1 == assistant.parts.len() => {}
            MessagePart::ToolCall {
                call_id,
                name,
                arguments,
            } if valid(call_id)
                && valid(name)
                && ids.insert(call_id)
                && arguments.is_object()
                && !matches!(
                    name.as_str(),
                    "session_control" | "request_secret" | "read_mcp_resource"
                )
                && (name != "read" || arguments.get("native_pdf").is_none())
                && !live(name) =>
            {
                if !matches!(pending.next(), Some(MessagePart::ToolResult {
                    call_id: id, name: tool, cancelled: false, images, documents, recordings, ..
                }) if id == call_id && name == tool && images.is_empty()
                    && documents.is_empty() && recordings.is_empty())
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
    pending.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn batches() -> Vec<Message> {
        let session = Uuid::new_v4();
        let mut rows = vec![Message::text(session, Role::User, "repair", 0)];
        for id in ["first", "middle", "latest"] {
            rows.push(Message::new(
                session,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    id,
                    "read",
                    serde_json::json!({"path": "src/main.rs"}),
                )],
                1,
            ));
            rows.push(Message::new(
                session,
                Role::Tool,
                vec![MessagePart::tool_result(
                    id,
                    "read",
                    "界 é \"quoted\"",
                    false,
                    false,
                )],
                2,
            ));
        }
        rows
    }

    #[test]
    fn latest_batches_fit_the_same_serialized_byte_budget_exactly() {
        let rows = batches();
        let split = |size| batch_split(&rows, rows[0].session_id, size, |_| false);
        let size = |i| serde_json::to_vec(&rows[i..]).unwrap().len();
        assert_eq!(split(0), None);
        assert_eq!(split(size(5) - 1), None);
        assert_eq!(split(size(5)), Some(5));
        assert_eq!(split(size(3) - 1), Some(5));
        assert_eq!(split(size(3)), Some(3));
        assert_eq!(split(size(0)), Some(3));
        assert_eq!(
            batch_split(&rows, rows[0].session_id, size(0), |_| true),
            None
        );
        let mut continued = rows.clone();
        continued[0].parts = vec![MessagePart::compaction("prior summary", Uuid::new_v4())];
        assert_eq!(
            batch_split(&continued, rows[0].session_id, size(3), |_| false),
            Some(3)
        );
    }

    #[test]
    fn ambiguous_interrupted_and_private_batches_never_select_a_new_boundary() {
        let clean = batches();
        let split = |rows: &[Message]| batch_split(rows, clean[0].session_id, 48 * 1024, |_| false);
        assert_eq!(split(&clean[..3]), None);
        assert_eq!(split(&clean[..6]), None);
        for (index, replacement) in [
            (0, MessagePart::image("image/png", "omitted", None)),
            (
                1,
                MessagePart::tool_call("first", "read", serde_json::json!({"native_pdf":true})),
            ),
            (
                2,
                MessagePart::tool_result("first", "other", "", false, false),
            ),
            (
                3,
                MessagePart::tool_call("middle", "read", serde_json::Value::Null),
            ),
            (4, MessagePart::cancelled_tool_result("middle", "read", "")),
            (
                5,
                MessagePart::tool_call("changed", "read", serde_json::json!({})),
            ),
            (
                6,
                MessagePart::tool_result_with_images(
                    "latest",
                    "read",
                    "",
                    false,
                    false,
                    vec![crate::message::ToolResultImage::new(
                        "image/png",
                        "omitted",
                        None,
                    )],
                ),
            ),
        ] {
            let mut rows = clean.clone();
            rows[index].parts[0] = replacement;
            assert_eq!(split(&rows), None);
        }
        for hidden in [
            MessagePart::reasoning("private", Some("signature".into())),
            MessagePart::ProviderReplay(crate::message::ProviderReplay {
                provider: "test".into(),
                data: serde_json::json!({}),
            }),
        ] {
            let mut rows = clean.clone();
            rows[5].parts.insert(0, hidden);
            assert_eq!(split(&rows), None);
        }
        let mut rows = clean.clone();
        rows[3].parts.extend_from_slice(&clean[3].parts);
        rows[4].parts.extend_from_slice(&clean[4].parts);
        assert_eq!(split(&rows), None);
        let mut rows = clean.clone();
        rows[2].id = rows[4].id;
        assert_eq!(split(&rows), None);
        let mut rows = clean.clone();
        rows[4].session_id = Uuid::new_v4();
        assert_eq!(split(&rows), None);
    }

    #[test]
    fn keep_limit_never_separates_tool_results_from_their_calls() {
        let id = Uuid::new_v4();
        let rows = [
            Message::text(id, Role::User, "very old".repeat(100), 1),
            Message::text(id, Role::Assistant, "old response", 2),
            Message::text(id, Role::User, "try both", 3),
            Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("c1", "read", serde_json::json!({})),
                    MessagePart::tool_call("c2", "read", serde_json::json!({})),
                ],
                4,
            ),
            Message::new(
                id,
                Role::Tool,
                vec![MessagePart::tool_result("c1", "read", "one", false, false)],
                5,
            ),
            Message::new(
                id,
                Role::Tool,
                vec![MessagePart::tool_result("c2", "read", "two", false, false)],
                6,
            ),
            Message::text(id, Role::Assistant, "done", 7),
            Message::text(id, Role::User, "next", 8),
            Message::text(id, Role::Assistant, "ok", 9),
        ];
        let size = |start| {
            crate::agent::budget::messages(&rows[start..]) as u32 + (rows.len() - start) as u32
        };
        assert_eq!(prefix(&rows, 0).len(), rows.len());
        assert_eq!(prefix(&rows, size(7) - 1).len(), rows.len());
        assert_eq!(prefix(&rows, size(7)).len(), 7);
        for count in size(7)..size(2) {
            assert_eq!(prefix(&rows, count).len(), 7);
        }
        assert_eq!(prefix(&rows, size(2)).len(), 2);
        assert_eq!(prefix(&rows, u32::MAX).len(), 7);
    }
}
