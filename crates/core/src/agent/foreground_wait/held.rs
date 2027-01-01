//! Prior visible replies for a failed background job. Each handle belongs
//! to one launch, even when a later job resumes the same session and label.

use crate::{agent::MessageStore, Message, MessagePart, Role};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// Leave room for the status, failure and label in the 8 KiB parent report.
const LIMIT: usize = 6144;
const MAX_REPLIES: usize = 8;

#[derive(Clone)]
pub(in crate::agent) struct Held {
    writer: CancellationToken,
    saved: Arc<Mutex<Option<Saved>>>,
}

struct Saved {
    store: Arc<dyn MessageStore>,
    session: Uuid,
    replies: Vec<(Uuid, String)>,
    omitted: bool,
}

impl Held {
    pub(in crate::agent) fn new(writer: CancellationToken) -> Self {
        Self {
            writer,
            saved: Arc::default(),
        }
    }

    pub(super) fn remember(&self, store: &Arc<dyn MessageStore>, message: &Message) {
        if self.writer.is_cancelled() {
            return;
        }
        let Some(text) = visible(message) else { return };
        let Ok(mut slot) = self.saved.lock() else {
            return;
        };
        let saved = slot.get_or_insert_with(|| Saved {
            store: store.clone(),
            session: message.session_id,
            replies: Vec::new(),
            omitted: false,
        });
        if saved.session != message.session_id || !Arc::ptr_eq(&saved.store, store) {
            *slot = None;
            return;
        }
        saved.replies.push((message.id, text));
        while saved.replies.len() > MAX_REPLIES
            || saved.replies.iter().map(|(_, s)| s.len()).sum::<usize>() > LIMIT
        {
            saved.replies.remove(0);
            saved.omitted = true;
        }
    }

    pub(in crate::agent) fn prior(&self, session: Uuid) -> Option<String> {
        // Claim once. Do not hold any job or runner lock across storage I/O.
        let saved = self.saved.lock().ok()?.take()?;
        if self.writer.is_cancelled() || session != saved.session {
            return None;
        }
        // The child store remains bound to both the submitted prompt and
        // its launcher. Rewinds, archived sessions and unreadable rows
        // suppress the excerpt, never the original cancellation or error.
        saved.store.check_submitted_turn().ok()?;
        let history = saved.store.load_messages(session).ok()?;
        let mut rows = history.iter();
        let mut text = String::new();
        if saved.omitted {
            text.push_str("[Earlier replies omitted]\n\n");
        }
        for (id, expected) in saved.replies {
            let row = rows.find(|m| m.id == id)?;
            if row.session_id != session || visible(row)? != expected {
                return None;
            }
            text.push_str(&expected);
            text.push_str("\n\n");
        }
        saved.store.check_submitted_turn().ok()?;
        (!self.writer.is_cancelled()).then(|| text.trim_end().to_owned())
    }
}

fn visible(message: &Message) -> Option<String> {
    if message.role != Role::Assistant {
        return None;
    }
    let mut text = String::new();
    let mut truncated = false;
    for part in &message.parts {
        match part {
            MessagePart::Text { text: part } => {
                let mut end = part.len().min(LIMIT - text.len());
                while !part.is_char_boundary(end) {
                    end -= 1;
                }
                text.push_str(&part[..end]);
                truncated |= end < part.len();
            }
            MessagePart::Reasoning { .. }
            | MessagePart::StepMeta { .. }
            | MessagePart::ProviderReplay(_) => {}
            _ => return None,
        }
    }
    if text.trim().is_empty() {
        return None;
    }
    if truncated {
        let suffix = "… [truncated]";
        let mut end = LIMIT - suffix.len();
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str(suffix);
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentError, InMemoryMessageStore};

    fn store() -> Arc<dyn MessageStore> {
        Arc::new(InMemoryMessageStore::new())
    }

    #[test]
    fn held_prior_is_launch_scoped_ordered_and_consumed_once() {
        let id = Uuid::new_v4();
        let db = store();
        let prior = Held::new(CancellationToken::new());
        db.save_message(&Message::text(id, Role::Assistant, "previous launch", 0))
            .unwrap();
        for (i, body) in ["first", "second"].iter().enumerate() {
            let mut row = Message::text(id, Role::Assistant, *body, i as i64);
            row.parts.push(MessagePart::Reasoning {
                text: "not visible".to_owned(),
                signature: None,
            });
            row.parts.push(MessagePart::text("!"));
            db.save_message(&row).unwrap();
            prior.remember(&db, &row);
        }
        db.save_message(&Message::text(id, Role::Assistant, "interrupted stream", 3))
            .unwrap();
        assert_eq!(prior.prior(id).as_deref(), Some("first!\n\nsecond!"));
        assert!(prior.prior(id).is_none());
    }

    #[test]
    fn held_prior_fails_closed_on_history_or_scope_changes() {
        let id = Uuid::new_v4();
        for issue in [
            "missing",
            "rewritten",
            "scope",
            "session",
            "store",
            "tool",
            "whitespace",
        ] {
            let db = store();
            let scope = CancellationToken::new();
            let prior = Held::new(scope.clone());
            let mut row = Message::text(id, Role::Assistant, "not shared", 0);
            match issue {
                "tool" => row.parts.push(MessagePart::ToolCall {
                    call_id: "1".into(),
                    name: "bash".into(),
                    arguments: serde_json::json!({}),
                }),
                "whitespace" => row.parts = vec![MessagePart::text(" \n\t")],
                _ => {}
            }
            prior.remember(&db, &row);
            if issue == "rewritten" {
                row.parts = vec![MessagePart::text("another result")];
            }
            if issue != "missing" {
                db.save_message(&row).unwrap();
            }
            if issue == "scope" {
                scope.cancel();
            }
            if issue == "store" {
                prior.remember(&store(), &row);
            }
            assert!(
                prior
                    .prior(if issue == "session" {
                        Uuid::new_v4()
                    } else {
                        id
                    })
                    .is_none(),
                "{issue}"
            );
        }
    }

    #[test]
    fn held_prior_revalidates_the_launcher_after_reading_history() {
        struct LostOwner(InMemoryMessageStore, std::sync::atomic::AtomicBool);
        impl MessageStore for LostOwner {
            fn load_messages(&self, id: Uuid) -> Result<Vec<Message>, AgentError> {
                self.1.store(true, std::sync::atomic::Ordering::SeqCst);
                self.0.load_messages(id)
            }
            fn save_message(&self, message: &Message) -> Result<(), AgentError> {
                self.0.save_message(message)
            }
            fn check_submitted_turn(&self) -> Result<(), AgentError> {
                if self.1.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(AgentError::Storage("rewound".into()));
                }
                Ok(())
            }
        }
        let db: Arc<dyn MessageStore> =
            Arc::new(LostOwner(InMemoryMessageStore::new(), false.into()));
        let id = Uuid::new_v4();
        let row = Message::text(id, Role::Assistant, "not disclosed", 1);
        let prior = Held::new(CancellationToken::new());
        db.save_message(&row).unwrap();
        prior.remember(&db, &row);
        db.check_submitted_turn().unwrap();
        assert!(prior.prior(id).is_none());
        assert!(db.check_submitted_turn().is_err());
    }

    #[test]
    fn held_prior_bounds_utf8_text_and_the_number_of_replies() {
        for large in [false, true] {
            let id = Uuid::new_v4();
            let prior = Held::new(CancellationToken::new());
            let db = store();
            for i in 0..=MAX_REPLIES {
                let body = if large && i == MAX_REPLIES {
                    format!("last {}", "🐱".repeat(LIMIT))
                } else {
                    format!("reply{i}")
                };
                let row = Message::text(id, Role::Assistant, body, i as i64);
                db.save_message(&row).unwrap();
                prior.remember(&db, &row);
            }
            let text = prior.prior(id).unwrap();
            assert!(text.starts_with("[Earlier replies omitted]"));
            assert!(!text.contains("reply0"));
            assert!(text.len() < 6550);
            if large {
                assert!(text.contains("last 🐱") && text.ends_with("🐱… [truncated]"));
            } else {
                assert_eq!(text.matches("reply").count(), MAX_REPLIES);
            }
        }
    }
}
