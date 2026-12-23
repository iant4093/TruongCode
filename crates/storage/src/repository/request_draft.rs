//! Bounded read of one user-selected request. A reused prompt cannot be
//! reconstructed by dropping unsupported, hidden or out-of-order parts.
use super::{Connection, Message, MessagePart, Role, SqliteRepository, StorageError};
use opencode_core::document::MAX_MESSAGE_ATTACHMENTS;
use rusqlite::params;
use uuid::Uuid;

const MAX_PARTS: usize = MAX_MESSAGE_ATTACHMENTS + 1;
// Standard base64 for the 20 MiB media budget plus a 1 MiB context,
// its two longest possible fences, JSON escapes and the typed prompt.
const MAX_JSON: usize = 32 * 1024 * 1024;
const MAX_TEXT_JSON: usize = 4 * 1024 * 1024;
const SELECT_PARTS: &str = "SELECT id, seq, kind, payload_json FROM message_parts
             WHERE message_id=?1 ORDER BY seq LIMIT ?2";

/// One display-owned message and the immutable identities of its stored
/// parts. Saving over the same message ID replaces every part ID.
pub struct ReviewedRequest {
    message: Message,
    workspace: String,
    session_created_at: i64,
    parts: Vec<(Uuid, blake3::Hash)>,
}

impl ReviewedRequest {
    /// Complete, ordered original message. The caller still validates the
    /// media payloads against its current attachment policy.
    pub fn message(&self) -> &Message {
        &self.message
    }

    fn owned_by(&self, db: &Connection) -> Result<bool, StorageError> {
        let request = &self.message;
        Ok(db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions s JOIN messages m ON m.session_id=s.id
                WHERE s.id=?1 AND s.workspace_path=?2 AND s.created_at=?3
                    AND s.parent_id IS NULL AND m.id=?4 AND m.created_at=?5 AND m.role='user'
                    AND NOT EXISTS (SELECT 1 FROM session_archives a WHERE a.session_id=s.id AND a.archived=1)
            )",
            params![
                request.session_id.to_string(),
                self.workspace,
                self.session_created_at,
                request.id.to_string(),
                request.created_at
            ],
            |row| row.get(0),
        )?)
    }

    /// Recheck after asynchronous validation, including a same-ID rewrite,
    /// without cloning or decoding any media a second time.
    pub fn is_current(&self, repository: &SqliteRepository) -> Result<bool, StorageError> {
        let mut db = repository.lock()?;
        let tx = db.transaction()?;
        if !self.owned_by(&tx)? {
            return Ok(false);
        }
        let mut parts = tx.prepare_cached(SELECT_PARTS)?;
        let mut rows = parts.query(params![self.message.id.to_string(), MAX_PARTS as i64 + 1])?;
        let mut remaining = MAX_JSON;
        for (seq, (expected, digest)) in self.parts.iter().enumerate() {
            let Some(row) = rows.next()? else {
                return Ok(false);
            };
            let rusqlite::types::ValueRef::Text(payload) = row.get_ref(3)? else {
                return Ok(false);
            };
            if payload.len() > remaining
                || row.get_ref(2)?.as_str().ok() != Some(self.message.parts[seq].kind())
                || blake3::hash(payload) != *digest
                || row.get_ref(0)?.as_str().ok() != Some(expected.to_string().as_str())
                || row.get::<_, i64>(1)? != seq as i64
            {
                return Ok(false);
            }
            remaining -= payload.len();
        }
        Ok(rows.next()?.is_none())
    }
}

impl SqliteRepository {
    /// Load only the requested user record on a visible primary session.
    /// Validate owner and parts in one SQLite snapshot. Never silently
    /// truncate or substitute another row when the selection goes stale.
    pub fn read_user_request(
        &self,
        workspace: &str,
        session_id: Uuid,
        session_created_at: i64,
        message_id: Uuid,
        created_at: i64,
    ) -> Result<Option<ReviewedRequest>, StorageError> {
        let mut request = ReviewedRequest {
            workspace: workspace.to_owned(),
            session_created_at,
            message: Message {
                id: message_id,
                session_id,
                created_at,
                role: Role::User,
                parts: Vec::new(),
            },
            parts: Vec::new(),
        };
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if !request.owned_by(&tx)? {
            return Ok(None);
        }
        let mut parts = tx.prepare_cached(SELECT_PARTS)?;
        let mut rows = parts.query(params![message_id.to_string(), MAX_PARTS as i64 + 1])?;
        let mut remaining = MAX_JSON;
        let mut media = 0;
        let mut recordings = 0;
        while let Some(row) = rows.next()? {
            let seq = request.parts.len();
            if seq >= MAX_PARTS || row.get::<_, i64>(1)? != seq as i64 {
                return Ok(None);
            }
            let Some(id) = row
                .get_ref(0)?
                .as_str()
                .ok()
                .and_then(|value| Uuid::parse_str(value).ok())
            else {
                return Ok(None);
            };
            let Some(kind) = row.get_ref(2)?.as_str().ok() else {
                return Ok(None);
            };
            let rusqlite::types::ValueRef::Text(payload) = row.get_ref(3)? else {
                return Ok(None);
            };
            if payload.len() > remaining {
                return Ok(None);
            }
            remaining -= payload.len();
            match kind {
                "text" if seq == 0 && payload.len() <= MAX_TEXT_JSON => {}
                "image" | "document" if media < MAX_MESSAGE_ATTACHMENTS => media += 1,
                "recording"
                    if media < MAX_MESSAGE_ATTACHMENTS
                        && recordings < opencode_core::recording::MAX_MESSAGE_RECORDINGS =>
                {
                    recordings += 1;
                    media += 1;
                }
                _ => return Ok(None),
            }
            let part: MessagePart = serde_json::from_slice(payload)?;
            if part.kind() != kind {
                return Ok(None);
            }
            request.parts.push((id, blake3::hash(payload)));
            request.message.parts.push(part);
        }
        Ok((!request.parts.is_empty()).then_some(request))
    }
}
