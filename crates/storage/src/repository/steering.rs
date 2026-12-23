//! Check saved prompts and steering receipts without loading chat history.
use super::{
    params, MessagePart, OptionalExtension, SessionRecord, SqliteRepository, StorageError, Uuid,
};
use opencode_core::agent::MAX_STEER_PROMPT_LENGTH;

impl SqliteRepository {
    /// Check an admitted steer after a missed delivery event or at turn end.
    ///
    /// Use the receipt's message ID and the exact text admitted by the runner.
    /// A matching primary owner and single persisted user text part prove
    /// delivery. A missing receipt on the same owner returns Some(false). This
    /// is only a snapshot, never permission to resend. A stale owner, malformed
    /// input or conflicting message returns None. Callers keep uncertain
    /// prompts paused and never infer success from matching text alone.
    pub fn steer_delivered(
        &self,
        owner: &SessionRecord,
        message_id: Uuid,
        text: &str,
    ) -> Result<Option<bool>, StorageError> {
        if owner.parent_id.is_some()
            || text.is_empty()
            || text.trim() != text
            || text.chars().count() > MAX_STEER_PROMPT_LENGTH
        {
            return Ok(None);
        }
        self.match_user_text(owner, message_id, text, None)
    }

    /// Validate the exact single text part of a visible saved prompt in
    /// an unarchived primary conversation. The stored payload never leaves
    /// SQLite, even if another client has replaced it with a recording.
    pub fn matches_saved_prompt(
        &self,
        owner: &SessionRecord,
        message_id: Uuid,
        created_at: i64,
        text: &str,
    ) -> Result<bool, StorageError> {
        if owner.parent_id.is_some()
            || message_id.is_nil()
            || text.is_empty()
            || text.len() > 64 * 1024
        {
            return Ok(false);
        }
        Ok(self.match_user_text(owner, message_id, text, Some(created_at))? == Some(true))
    }

    fn match_user_text(
        &self,
        owner: &SessionRecord,
        message_id: Uuid,
        text: &str,
        saved_at: Option<i64>,
    ) -> Result<Option<bool>, StorageError> {
        // Compare the exact representation written by insert_parts. One SQL
        // statement pins the owner and receipt to the same read snapshot and
        // avoids returning unrelated or oversized stored payloads to the host.
        let expected = serde_json::to_string(&MessagePart::text(text))?;
        let db = self.lock()?;
        let visibility = if saved_at.is_some() {
            crate::archive::unarchived_filter(&db)?
        } else {
            ""
        };
        // CASE is lazy. Check kind, byte length and part count before
        // comparing text, so an oversized replacement stays on disk.
        let sql = format!(
            "SELECT CASE
                WHEN m.id IS NULL THEN 0
                WHEN m.session_id = s.id AND m.role = 'user'
                  AND (?6 IS NULL OR m.created_at = ?6)
                  AND p.kind = 'text' AND typeof(p.payload_json) = 'text'
                  AND octet_length(p.payload_json) = octet_length(?5)
                  AND NOT EXISTS (
                    SELECT 1 FROM message_parts extra
                    WHERE extra.message_id = m.id AND extra.seq <> 0
                  ) THEN CASE WHEN p.payload_json = ?5 THEN 1 END
                ELSE NULL
             END
             FROM sessions s
             LEFT JOIN messages m ON m.id = ?4
             LEFT JOIN message_parts p ON p.message_id = m.id AND p.seq = 0
             WHERE s.id = ?1 AND s.workspace_path = ?2 AND s.created_at = ?3
               AND s.parent_id IS NULL {visibility}"
        );
        let result = db
            .query_row(
                &sql,
                params![
                    owner.id.to_string(),
                    owner.workspace_path,
                    owner.created_at,
                    message_id.to_string(),
                    expected,
                    saved_at
                ],
                |row| row.get::<_, Option<bool>>(0),
            )
            .optional()?;
        Ok(result.flatten())
    }
}
