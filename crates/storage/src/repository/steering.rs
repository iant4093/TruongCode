//! Resolve a mid-turn steering receipt without reading any other history.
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
        // Compare the exact representation written by insert_parts. One SQL
        // statement pins the owner and receipt to the same read snapshot and
        // avoids returning unrelated or oversized stored payloads to the host.
        let expected = serde_json::to_string(&MessagePart::text(text))?;
        let db = self.lock()?;
        let result = db
            .query_row(
                "SELECT CASE
                WHEN m.id IS NULL THEN 0
                WHEN m.session_id = s.id AND m.role = 'user'
                  AND p.kind = 'text' AND p.payload_json = ?5
                  AND NOT EXISTS (
                    SELECT 1 FROM message_parts extra
                    WHERE extra.message_id = m.id AND extra.seq <> 0
                  ) THEN 1
                ELSE NULL
             END
             FROM sessions s
             LEFT JOIN messages m ON m.id = ?4
             LEFT JOIN message_parts p ON p.message_id = m.id AND p.seq = 0
             WHERE s.id = ?1 AND s.workspace_path = ?2 AND s.created_at = ?3
               AND s.parent_id IS NULL",
                params![
                    owner.id.to_string(),
                    owner.workspace_path,
                    owner.created_at,
                    message_id.to_string(),
                    expected
                ],
                |row| row.get::<_, Option<bool>>(0),
            )
            .optional()?;
        Ok(result.flatten())
    }
}
