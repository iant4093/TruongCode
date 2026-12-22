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

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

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
