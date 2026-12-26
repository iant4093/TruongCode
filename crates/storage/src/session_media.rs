//! Reclaimable attachments. The host records the exact user image or
//! recording it displayed, then may retrieve that one part after its payload
//! leaves memory. Neither an arbitrary path nor a query for older sessions
//! is accepted. This uses the existing message and ordered-part indexes.

use crate::repository::{SqliteRepository, StorageError};
use opencode_core::{document::MAX_MESSAGE_IMAGE_BYTES, Message, MessagePart, Role};
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

mod recording;
pub use recording::VisibleRecording;

const MAX_ENCODED: usize = MAX_MESSAGE_IMAGE_BYTES.div_ceil(3) * 4;
const MAX_NAME: usize = 4096;
const MAX_PAYLOAD: usize = MAX_ENCODED + MAX_NAME * 6 + 256;

/// A bounded, process-local reference with no retained bytes, title, or
/// filename. It is not serializable or accepted from IPC.
#[derive(Clone, PartialEq, Eq)]
pub struct VisibleImage {
    session: Uuid,
    message: Uuid,
    created_at: i64,
    ordinal: i64,
    fingerprint: blake3::Hash,
}

fn image_fingerprint(part: &MessagePart) -> Option<blake3::Hash> {
    let MessagePart::Image {
        media_type,
        data,
        name,
    } = part
    else {
        return None;
    };
    if !matches!(
        media_type.as_str(),
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    ) || data.is_empty()
        || data.len() > MAX_ENCODED
        || !data.len().is_multiple_of(4)
        || name.as_ref().is_some_and(|value| value.len() > MAX_NAME)
    {
        return None;
    }
    let mut hash = blake3::Hasher::new();
    hash.update(media_type.as_bytes());
    hash.update(&[u8::from(name.is_some())]);
    if let Some(name) = name {
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
    }
    hash.update(data.as_bytes());
    Some(hash.finalize())
}

impl VisibleImage {
    /// Capture a user image while rendering an already-admitted message.
    /// The caller supplies the part ordinal, not the transcript row number.
    pub fn capture(message: &Message, part_index: usize) -> Option<Self> {
        if message.role != Role::User {
            return None;
        }
        Some(Self {
            session: message.session_id,
            message: message.id,
            created_at: message.created_at,
            ordinal: i64::try_from(part_index).ok()?,
            fingerprint: image_fingerprint(message.parts.get(part_index)?)?,
        })
    }
}

impl SqliteRepository {
    /// One lookup, scoped to the exact active chat and parent, with no
    /// transcript scan or permission to reopen the original file. The
    /// thumbnail decoder still validates base64, format and dimensions.
    pub fn visible_image(
        &self,
        workspace: &str,
        session: Uuid,
        parent: Option<Uuid>,
        image: &VisibleImage,
    ) -> Result<Option<String>, StorageError> {
        if image.session != session {
            return Ok(None);
        }
        let payload: Option<String> = self
            .lock()?
            .query_row(
                "SELECT p.payload_json
             FROM sessions s
             JOIN messages m ON m.session_id=s.id
             JOIN message_parts p ON p.message_id=m.id
             WHERE s.id=?1 AND s.workspace_path=?2 AND s.parent_id IS ?3
               AND m.id=?4 AND m.role='user' AND m.created_at=?5
               AND p.seq=?6 AND p.kind='image'
               AND typeof(p.payload_json)='text' AND octet_length(p.payload_json) BETWEEN 1 AND ?7",
                params![
                    session.to_string(),
                    workspace,
                    parent.map(|id| id.to_string()),
                    image.message.to_string(),
                    image.created_at,
                    image.ordinal,
                    MAX_PAYLOAD as i64
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        // Keep malformed or replaced items out of both the preview and
        // diagnostics. This query never projects the rest of the message.
        let Ok(part) = serde_json::from_str::<MessagePart>(&payload) else {
            return Ok(None);
        };
        if image_fingerprint(&part) != Some(image.fingerprint) {
            return Ok(None);
        }
        Ok(match part {
            MessagePart::Image { data, .. } => Some(data),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    fn message(session: Uuid) -> Message {
        Message::new(
            session,
            Role::User,
            vec![
                MessagePart::image("image/png", "AQIDBA==", Some("first.png".into())),
                MessagePart::image("image/png", "BQYHCA==", Some("second.png".into())),
            ],
            44,
        )
    }

    #[test]
    fn an_evicted_image_is_bound_to_the_exact_message_part_and_workspace_owner() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let parent = repo
            .create_session(&NewSession::new("work", "test"))
            .unwrap();
        let child = repo
            .create_session(&NewSession::new("work", "test").with_parent_id(parent.id))
            .unwrap();
        let row = message(child.id);
        repo.append_message(&row).unwrap();
        let first = VisibleImage::capture(&row, 0).unwrap();
        let second = VisibleImage::capture(&row, 1).unwrap();
        let read = |part: &VisibleImage| {
            repo.visible_image("work", child.id, Some(parent.id), part)
                .unwrap()
        };
        assert_eq!(read(&first).as_deref(), Some("AQIDBA=="));
        assert_eq!(read(&second).as_deref(), Some("BQYHCA=="));
        assert!(repo
            .visible_image("work", parent.id, None, &first)
            .unwrap()
            .is_none());
        assert!(repo
            .visible_image("work", child.id, None, &first)
            .unwrap()
            .is_none());
        assert!(repo
            .visible_image("other", child.id, Some(parent.id), &first)
            .unwrap()
            .is_none());
        let mut altered = row.clone();
        altered.created_at += 1;
        assert!(read(&VisibleImage::capture(&altered, 1).unwrap()).is_none());
        altered.created_at = row.created_at;
        altered.parts.reverse();
        assert!(read(&VisibleImage::capture(&altered, 1).unwrap()).is_none());
        repo.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET workspace_path='moved' WHERE id=?1",
                [child.id.to_string()],
            )
            .unwrap();
        assert!(read(&second).is_none());
        assert!(repo.delete_session(child.id).unwrap());
        assert!(repo
            .visible_image("moved", child.id, Some(parent.id), &second)
            .unwrap()
            .is_none());
    }

    #[test]
    fn changed_names_equal_length_substitution_and_corrupt_parts_never_replace_a_visible_preview() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let session = repo
            .create_session(&NewSession::new("work", "test"))
            .unwrap();
        let row = message(session.id);
        repo.append_message(&row).unwrap();
        let first = VisibleImage::capture(&row, 0).unwrap();
        let second = VisibleImage::capture(&row, 1).unwrap();
        for replacement in [
            serde_json::to_string(&MessagePart::image(
                "image/png",
                "AQIDBA==",
                Some("other.png".into()),
            ))
            .unwrap(),
            serde_json::to_string(&MessagePart::image(
                "image/png",
                "BQYHCA==",
                Some("first.png".into()),
            ))
            .unwrap(),
            serde_json::to_string(&MessagePart::image(
                "image/gif",
                "AQIDBA==",
                Some("first.png".into()),
            ))
            .unwrap(),
            String::from("{"),
            "x".repeat(MAX_PAYLOAD + 1),
        ] {
            repo.lock()
                .unwrap()
                .execute(
                    "UPDATE message_parts SET payload_json=?1 WHERE seq=0",
                    [replacement],
                )
                .unwrap();
            assert!(repo
                .visible_image("work", session.id, None, &first)
                .unwrap()
                .is_none());
            assert_eq!(
                repo.visible_image("work", session.id, None, &second)
                    .unwrap()
                    .as_deref(),
                Some("BQYHCA==")
            );
        }
    }

    #[test]
    fn only_bounded_user_images_can_create_a_reference() {
        let mut row = message(Uuid::new_v4());
        assert!(VisibleImage::capture(&row, 2).is_none());
        row.role = Role::Assistant;
        assert!(VisibleImage::capture(&row, 0).is_none());
        row.role = Role::User;
        for unsupported in [
            MessagePart::image("image/svg+xml", "ABCD", None),
            MessagePart::document("application/pdf", "ABCD", None),
            MessagePart::image("image/png", "ABCD", Some("x".repeat(MAX_NAME + 1))),
            MessagePart::image("image/png", "x".repeat(MAX_ENCODED + 4), None),
        ] {
            row.parts[0] = unsupported;
            assert!(VisibleImage::capture(&row, 0).is_none());
        }
    }
}
