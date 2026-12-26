//! Project a single saved user image group or a single assistant call and
//! its immediate tool result. Never search other turns by call ID alone.
use super::{MessagePart, SqliteRepository, StorageError};
use opencode_core::{
    agent::ImageAttachment, document::MAX_MESSAGE_IMAGES, image::MAX_TOOL_RESULT_IMAGES,
};
use rusqlite::params;
use uuid::Uuid;

const MAX_BYTES: usize = 32 * 1024 * 1024;

/// Native-only. The revision includes the immutable part IDs, so a save
/// over the same message during a native dialog cannot authorize a copy.
pub struct ChatImageSource {
    pub images: Vec<ImageAttachment>,
    pub revision: blake3::Hash,
}

impl SqliteRepository {
    /// Read one visible primary chat in a single SQLite snapshot. The
    /// caller still verifies the selected digest, raster and active chat.
    pub fn chat_image_source(
        &self,
        workspace: &str,
        session: Uuid,
        created_at: i64,
        message: Uuid,
        call: Option<&str>,
    ) -> Result<Option<ChatImageSource>, StorageError> {
        if call.is_some_and(|id| {
            id.trim().is_empty() || id.len() > 512 || id.chars().any(char::is_control)
        }) {
            return Ok(None);
        }
        let db = self.lock()?;
        // Sort just the part metadata. Only return payloads once the complete
        // candidate group is known to fit, including the duplicate detection row.
        let mut query = db.prepare_cached(
            "WITH selected AS (
                SELECT id,role,created_at,seq FROM messages
                WHERE session_id=?1 AND seq >= (
                    SELECT m.seq FROM messages m JOIN sessions s ON s.id=m.session_id
                    WHERE m.session_id=?1 AND m.id=?2 AND s.workspace_path=?3 AND s.created_at=?4
                      AND s.parent_id IS NULL AND m.role=CASE WHEN ?5 IS NULL THEN 'user' ELSE 'assistant' END
                      AND NOT EXISTS (SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)
                ) ORDER BY seq LIMIT CASE WHEN ?5 IS NULL THEN 1 ELSE 2 END
            ), matched AS MATERIALIZED (
                SELECT m.id, m.role, m.created_at, m.seq AS turn_seq, p.id AS part_id,
                       p.seq, p.kind, octet_length(p.payload_json) AS size
                FROM selected m JOIN message_parts p ON p.message_id=m.id
                WHERE (?5 IS NULL AND p.kind='image')
                   OR (?5 IS NOT NULL AND p.kind IN ('tool_call','tool_result')
                       AND CASE WHEN octet_length(p.payload_json)>?6 THEN 1
                                ELSE json_extract(p.payload_json,'$.call_id')=?5 END)
                ORDER BY m.seq,p.seq LIMIT ?7
            )
            SELECT id,role,created_at,part_id,seq,kind,
                   (SELECT payload_json FROM message_parts WHERE id=matched.part_id)
            FROM matched WHERE (SELECT sum(size) FROM matched) <= ?6
            ORDER BY turn_seq,seq"
        )?;
        let mut rows = query.query(params![
            session.to_string(),
            message.to_string(),
            workspace,
            created_at,
            call,
            MAX_BYTES as i64,
            (MAX_MESSAGE_IMAGES + 1) as i64,
        ])?;
        let mut revision = blake3::Hasher::new();
        let mut remaining = MAX_BYTES;
        let mut images = Vec::new();
        let mut tool = None;
        let mut seen = 0;
        while let Some(row) = rows.next()? {
            seen += 1;
            let id = row
                .get_ref(0)?
                .as_str()
                .ok()
                .and_then(|s| Uuid::parse_str(s).ok());
            let Some(id) = id else {
                return Ok(None);
            };
            let role = row.get_ref(1)?.as_str().ok();
            let part_id = row
                .get_ref(3)?
                .as_str()
                .ok()
                .and_then(|s| Uuid::parse_str(s).ok());
            let Some(part_id) = part_id else {
                return Ok(None);
            };
            let Some(raw) = row
                .get_ref(6)?
                .as_str()
                .ok()
                .filter(|s| s.len() <= remaining)
            else {
                return Ok(None);
            };
            remaining -= raw.len();
            let Ok(part) = serde_json::from_str::<MessagePart>(raw) else {
                return Ok(None);
            };
            if row.get_ref(5)?.as_str().ok() != Some(part.kind()) {
                return Ok(None);
            }
            revision.update(id.as_bytes());
            revision.update(&row.get::<_, i64>(2)?.to_le_bytes());
            revision.update(part_id.as_bytes());
            revision.update(&row.get::<_, i64>(4)?.to_le_bytes());
            revision.update(blake3::hash(raw.as_bytes()).as_bytes());
            match (call, role, part) {
                (
                    None,
                    Some("user"),
                    MessagePart::Image {
                        data,
                        media_type,
                        name,
                    },
                ) if id == message && seen <= MAX_MESSAGE_IMAGES => {
                    images.push(ImageAttachment {
                        data,
                        media_type,
                        name,
                    });
                }
                (Some(target), Some("assistant"), MessagePart::ToolCall { call_id, name, .. })
                    if seen == 1
                        && id == message
                        && target == call_id
                        && !name.trim().is_empty()
                        && !name.trim().eq_ignore_ascii_case("todowrite") =>
                {
                    tool = Some(name);
                }
                (
                    Some(target),
                    Some("tool"),
                    MessagePart::ToolResult {
                        call_id,
                        name,
                        images: items,
                        is_error: false,
                        ..
                    },
                ) if seen == 2
                    && id != message
                    && target == call_id
                    && tool.as_ref() == Some(&name)
                    && items.len() <= MAX_TOOL_RESULT_IMAGES =>
                {
                    images.extend(items.into_iter().map(|it| ImageAttachment {
                        data: it.data,
                        media_type: it.media_type,
                        name: it.name,
                    }));
                }
                _ => return Ok(None),
            }
        }
        Ok((!images.is_empty()).then(|| ChatImageSource {
            images,
            revision: revision.finalize(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, Role, ToolResultImage};
    use serde_json::json;

    fn image(data: &str) -> MessagePart {
        MessagePart::Image {
            media_type: "image/png".into(),
            data: data.into(),
            name: None,
        }
    }

    #[test]
    fn chat_image_is_bound_to_its_visible_primary_owner_and_immutable_part_ids() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let s = db.create_session(&NewSession::new("w", "model")).unwrap();
        let msg = Message::new(
            s.id,
            Role::User,
            vec![image("one"), MessagePart::text("private"), image("two")],
            5,
        );
        db.append_message(&msg).unwrap();
        let read = || {
            db.chat_image_source("w", s.id, s.created_at, msg.id, None)
                .unwrap()
        };
        let before = read().unwrap();
        assert_eq!(before.images.len(), 2);
        assert_eq!(before.images[0].data, "one");
        assert_eq!(before.images[1].data, "two");
        db.save_message(&msg).unwrap();
        assert_ne!(before.revision, read().unwrap().revision);
        for (w, created, id) in [
            ("other", s.created_at, msg.id),
            ("w", s.created_at + 1, msg.id),
            ("w", s.created_at, Uuid::new_v4()),
        ] {
            assert!(db
                .chat_image_source(w, s.id, created, id, None)
                .unwrap()
                .is_none());
        }
        assert!(db
            .chat_image_source("w", s.id, s.created_at, msg.id, Some("call"))
            .unwrap()
            .is_none());
        let child = db
            .create_session(&NewSession::new("w", "model").with_parent_id(s.id))
            .unwrap();
        let task = Message::new(child.id, Role::User, vec![image("hidden")], 6);
        db.append_message(&task).unwrap();
        assert!(db
            .chat_image_source("w", child.id, child.created_at, task.id, None)
            .unwrap()
            .is_none());
        db.set_session_archived(s.id, true).unwrap();
        assert!(read().is_none());
    }

    fn call(name: &str) -> MessagePart {
        MessagePart::tool_call("call", name, json!({}))
    }

    fn outcome(name: &str, failed: bool) -> MessagePart {
        MessagePart::tool_result_with_images(
            "call",
            name,
            "text",
            failed,
            false,
            vec![ToolResultImage::new("image/png", "bytes", None)],
        )
    }

    #[test]
    fn chat_image_pairs_an_exact_call_in_an_older_turn_without_crossing_any_row() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let s = db.create_session(&NewSession::new("w", "m")).unwrap();
        let lookup = |id| {
            db.chat_image_source("w", s.id, s.created_at, id, Some("call"))
                .unwrap()
        };
        for (calls, results, break_pair) in [
            (vec![call("read")], vec![outcome("read", false)], true),
            (vec![call("read")], vec![outcome("edit", false)], false),
            (vec![call("read")], vec![outcome("read", true)], false),
            (
                vec![call(" TodoWrite ")],
                vec![outcome(" TodoWrite ", false)],
                false,
            ),
            (
                vec![call("read"), call("read")],
                vec![outcome("read", false)],
                false,
            ),
            (
                vec![call("read")],
                vec![outcome("read", false), outcome("read", false)],
                false,
            ),
        ] {
            let msg = Message::new(s.id, Role::Assistant, calls, 1);
            db.append_message(&msg).unwrap();
            if break_pair {
                db.append_message(&Message::new(s.id, Role::Assistant, vec![], 2))
                    .unwrap();
            }
            db.append_message(&Message::new(s.id, Role::Tool, results, 3))
                .unwrap();
            assert!(lookup(msg.id).is_none());
        }
        let ok = Message::new(s.id, Role::Assistant, vec![call("read")], 4);
        db.append_message(&ok).unwrap();
        db.append_message(&Message::new(
            s.id,
            Role::Tool,
            vec![outcome("read", false)],
            5,
        ))
        .unwrap();
        db.append_message(&Message::text(s.id, Role::User, "later", 6))
            .unwrap();
        assert_eq!(lookup(ok.id).unwrap().images[0].data, "bytes");
        for bad in ["", "call\n", "missing", &"a".repeat(513)] {
            assert!(db
                .chat_image_source("w", s.id, s.created_at, ok.id, Some(bad))
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn chat_image_never_returns_a_partial_group_or_malformed_raster_record() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let s = db.create_session(&NewSession::new("w", "model")).unwrap();
        let msg = Message::new(
            s.id,
            Role::User,
            vec![image("ok"); MAX_MESSAGE_IMAGES + 1],
            1,
        );
        db.append_message(&msg).unwrap();
        let read = || {
            db.chat_image_source("w", s.id, s.created_at, msg.id, None)
                .unwrap()
        };
        assert!(read().is_none());
        let mut msg = msg.clone();
        msg.parts.pop();
        db.save_message(&msg).unwrap();
        assert_eq!(
            db.chat_image_source("w", s.id, s.created_at, msg.id, None)
                .unwrap()
                .unwrap()
                .images
                .len(),
            MAX_MESSAGE_IMAGES
        );
        db.lock().unwrap().execute("UPDATE message_parts SET payload_json=CAST(X'FF' AS TEXT) WHERE message_id=?1 AND seq=(SELECT max(seq) FROM message_parts)",[msg.id.to_string()]).unwrap();
        assert!(read().is_none());
    }
}
