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
        AND (?8 IS NULL OR s.created_at=?8)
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
        let receipt = Self::index(message, ordinal)?;
        let MessagePart::Recording {
            media_type, data, ..
        } = message.parts.get(ordinal)?
        else {
            return None;
        };
        validate_recording_payload(media_type, data).ok()?;
        Some(receipt)
    }

    /// Bind a displayed row without base64 decoding each clip on session
    /// open. The receipt grants no access by itself. A selected recording
    /// must still match this exact row and pass the full container check.
    pub fn index(message: &Message, ordinal: usize) -> Option<Self> {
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
        if data.is_empty()
            || data.len() > MAX_ENCODED_RECORDING_LEN
            || !data.len().is_multiple_of(4)
            || opencode_core::recording::recording_kind(media_type).is_none()
        {
            return None;
        }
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
    /// Retrieve only the exact, newly validated recording's base64.
    /// A missing, corrupt, archived or replaced selection is unavailable.
    pub fn visible_recording(
        &self,
        workspace: &str,
        session: Uuid,
        parent: Option<Uuid>,
        recording: &VisibleRecording,
    ) -> Result<Option<String>, StorageError> {
        self.with_recording(workspace, session, parent, recording, |data, _| data)
    }

    /// Deliver bounded bytes to the selected local decoder. The terminal
    /// never needs to retain an encoded copy or decode the same part twice.
    pub fn visible_recording_bytes(
        &self,
        workspace: &str,
        session: Uuid,
        parent: Option<Uuid>,
        recording: &VisibleRecording,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        self.with_recording(workspace, session, parent, recording, |_, bytes| bytes)
    }

    fn with_recording<T>(
        &self,
        workspace: &str,
        session: Uuid,
        parent: Option<Uuid>,
        recording: &VisibleRecording,
        finish: impl FnOnce(String, Vec<u8>) -> T,
    ) -> Result<Option<T>, StorageError> {
        if recording.session != session {
            return Ok(None);
        }
        let selected = self.recording_at(
            workspace,
            (session, None),
            parent,
            (recording.message, recording.created_at),
            recording.ordinal,
            |payload| {
                // Compare on SQLite's bounded slice before parsing arbitrary
                // replacement JSON or copying anything out of the row.
                if blake3::hash(payload) != recording.fingerprint {
                    return None;
                }
                match serde_json::from_slice::<MessagePart>(payload) {
                    Ok(MessagePart::Recording {
                        media_type, data, ..
                    }) => Some((media_type, data)),
                    _ => None,
                }
            },
        )?;
        // Never run base64 and media validation under the SQLite lock.
        Ok(selected.and_then(|(mime, data)| {
            if data.len() > MAX_ENCODED_RECORDING_LEN {
                return None;
            }
            let bytes = opencode_core::decode_base64(&data).ok()?;
            opencode_core::recording::validate_recording_bytes(&mime, &bytes).ok()?;
            Some(finish(data, bytes))
        }))
    }

    /// Check a desktop projection against one saved user recording on a
    /// primary chat. The host verifies the displayed name, MIME and digest.
    /// Never hold the connection during verification or media decoding.
    pub fn reviewed_recording(
        &self,
        workspace: &str,
        session: (Uuid, i64),
        message: (Uuid, i64),
        ordinal: usize,
        matches: impl FnOnce(&str, Option<&str>, &str) -> bool,
    ) -> Result<Option<(String, usize)>, StorageError> {
        // The projection permits a leading text part plus the attachment cap.
        if ordinal > opencode_core::document::MAX_MESSAGE_ATTACHMENTS {
            return Ok(None);
        }
        // Parse only flat fields from the unverified row. A malformed payload
        // must not expand into tool arguments, nested media or another part.
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RecordingFields {
            #[serde(rename = "type")]
            kind: String,
            media_type: String,
            name: Option<String>,
            data: String,
        }
        let revision = self.saved_search_revision()?;
        let Some(part) = self.recording_at(
            workspace,
            (session.0, Some(session.1)),
            None,
            message,
            ordinal as i64,
            |payload| serde_json::from_slice::<RecordingFields>(payload).ok(),
        )?
        else {
            return Ok(None);
        };
        if part.kind != "recording"
            || part.name.as_ref().is_some_and(|name| name.len() > MAX_NAME)
            || !matches(&part.media_type, part.name.as_deref(), &part.data)
        {
            return Ok(None);
        }
        let Ok(size) = validate_recording_payload(&part.media_type, &part.data) else {
            return Ok(None);
        };
        // Reject intervening local or external writes, including an archive
        // or same-ID, same-size replacement, without loading the clip twice.
        Ok((self.saved_search_revision()? == revision).then_some((part.data, size)))
    }

    fn recording_at<T>(
        &self,
        workspace: &str,
        session: (Uuid, Option<i64>),
        parent: Option<Uuid>,
        message: (Uuid, i64),
        ordinal: i64,
        read: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Result<Option<T>, StorageError> {
        if workspace.trim().is_empty() {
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
                    session.0.to_string(),
                    workspace,
                    parent.map(|id| id.to_string()),
                    message.0.to_string(),
                    message.1,
                    ordinal,
                    MAX_ROW as i64,
                    session.1,
                ],
                |row| {
                    let ValueRef::Text(payload) = row.get_ref(0)? else {
                        return Ok(None);
                    };
                    if payload.len() > MAX_ROW {
                        return Ok(None);
                    }
                    Ok(read(payload))
                },
            )
            .optional()?;
        Ok(data.flatten())
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
