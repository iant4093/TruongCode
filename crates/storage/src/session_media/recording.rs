//! Point lookup for one user recording already presented in this process.

use super::{Message, MessagePart, Role, SqliteRepository, StorageError, Uuid, MAX_NAME};
use opencode_core::recording::{validate_recording_payload, MAX_ENCODED_RECORDING_LEN};
use rusqlite::{params, types::ValueRef, OptionalExtension};

const MAX_ROW: usize = MAX_ENCODED_RECORDING_LEN + MAX_NAME * 6 + 256;

const LOOKUP: &str = "
    SELECT p.payload_json
    FROM sessions s
    JOIN messages m ON m.session_id=s.id
    JOIN message_parts p ON p.message_id=m.id
    WHERE s.id=?1 AND s.workspace_path=?2 AND s.parent_id IS ?3
        AND m.id=?4 AND m.role='user' AND m.created_at=?5
        AND p.seq=?6 AND p.kind='recording'
        AND typeof(p.payload_json)='text' AND octet_length(p.payload_json) BETWEEN 1 AND ?7
        AND NOT EXISTS (SELECT 1 FROM session_archives a WHERE a.session_id=s.id AND a.archived=1)
        AND (s.parent_id IS NULL OR EXISTS (
            SELECT 1 FROM sessions parent
            WHERE parent.id=s.parent_id AND parent.id!=s.id AND parent.workspace_path=s.workspace_path
              AND NOT EXISTS (SELECT 1 FROM session_archives a WHERE a.session_id=parent.id AND a.archived=1)
        ))";

/// A process-local receipt. No filename, media bytes or transcript are retained.
#[derive(Clone, PartialEq, Eq)]
pub struct VisibleRecording {
    session: Uuid,
    message: Uuid,
    created_at: i64,
    ordinal: i64,
    fingerprint: blake3::Hash,
}

impl VisibleRecording {
    /// Capture the part at its original ordinal among all message parts.
    pub fn capture(message: &Message, ordinal: usize) -> Option<Self> {
        if message.role != Role::User {
            return None;
        }
        let part = message.parts.get(ordinal)?;
        let MessagePart::Recording {
            media_type,
            data,
            name,
        } = part
        else {
            return None;
        };
        if name.as_ref().is_some_and(|name| name.len() > MAX_NAME) {
            return None;
        }
        validate_recording_payload(media_type, data).ok()?;
        // The repository serializes a MessagePart directly. Hash that exact
        // representation, including the original optional name and MIME,
        // without keeping a second copy of the base64 in memory.
        let mut hash = blake3::Hasher::new();
        serde_json::to_writer(&mut hash, part).ok()?;
        Some(Self {
            session: message.session_id,
            message: message.id,
            created_at: message.created_at,
            ordinal: i64::try_from(ordinal).ok()?,
            fingerprint: hash.finalize(),
        })
    }
}

impl SqliteRepository {
    /// Retrieve only the exact, previously validated recording's base64.
    /// A missing, corrupt, archived or replaced selection is unavailable.
    pub fn visible_recording(
        &self,
        workspace: &str,
        session: Uuid,
        parent: Option<Uuid>,
        recording: &VisibleRecording,
    ) -> Result<Option<String>, StorageError> {
        if recording.session != session || workspace.trim().is_empty() {
            return Ok(None);
        }
        let db = self.lock()?;
        if crate::archive::unarchived_filter(&db)?.is_empty() {
            return Ok(None);
        }
        let mut query = db.prepare_cached(LOOKUP)?;
        let data = query
            .query_row(
                params![
                    session.to_string(),
                    workspace,
                    parent.map(|id| id.to_string()),
                    recording.message.to_string(),
                    recording.created_at,
                    recording.ordinal,
                    MAX_ROW as i64
                ],
                |row| {
                    let ValueRef::Text(payload) = row.get_ref(0)? else {
                        return Ok(None);
                    };
                    // Compare on SQLite's bounded slice before parsing arbitrary
                    // replacement JSON or copying anything out of the row.
                    if payload.len() > MAX_ROW || blake3::hash(payload) != recording.fingerprint {
                        return Ok(None);
                    }
                    Ok(match serde_json::from_slice::<MessagePart>(payload) {
                        Ok(MessagePart::Recording { data, .. }) => Some(data),
                        _ => None,
                    })
                },
            )
            .optional()?;
        Ok(data.flatten())
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
