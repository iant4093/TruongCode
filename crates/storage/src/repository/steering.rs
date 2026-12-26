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

    /// Confirm the latest saved, plain assistant row for a separately
    /// witnessed live completion. A partial stream can also have step
    /// metadata, so this test alone never establishes successful completion.
    /// No stored content or model information leaves the database.
    pub fn matches_saved_reply(
        &self,
        owner: &SessionRecord,
        message_id: Uuid,
        created_at: i64,
        text: &str,
    ) -> Result<bool, StorageError> {
        if owner.parent_id.is_some() || message_id.is_nil() || text.is_empty() || text.len() > 4096
        {
            return Ok(false);
        }
        let expected = serde_json::to_string(&MessagePart::text(text))?;
        let db = self.lock()?;
        let visibility = crate::archive::unarchived_filter(&db)?;
        // Check shape and lengths first, then use lazy CASE before touching
        // either value. A replacement blob or another part is never decoded.
        let sql = format!(
            "SELECT CASE
               WHEN p.kind = 'text' AND typeof(p.payload_json) = 'text'
                 AND octet_length(p.payload_json) = octet_length(?6)
                 AND meta.kind = 'step_meta' AND typeof(meta.payload_json) = 'text'
                 AND octet_length(meta.payload_json) BETWEEN 1 AND 8192
                 AND NOT EXISTS (
                   SELECT 1 FROM message_parts extra
                   WHERE extra.message_id = m.id AND extra.seq NOT IN (0, 1)
                 ) THEN CASE WHEN p.payload_json = ?6 AND json_valid(meta.payload_json)
                       THEN json_extract(meta.payload_json, '$.type') IS 'step_meta'
                       ELSE 0 END
               ELSE 0 END
             FROM sessions s
             JOIN messages m ON m.id = ?4 AND m.session_id = s.id
             JOIN message_parts p ON p.message_id = m.id AND p.seq = 0
             JOIN message_parts meta ON meta.message_id = m.id AND meta.seq = 1
             WHERE s.id = ?1 AND s.workspace_path = ?2 AND s.created_at = ?3
               AND s.parent_id IS NULL {visibility}
               AND m.role = 'assistant' AND m.created_at = ?5
               AND NOT EXISTS (
                 SELECT 1 FROM messages newer WHERE newer.session_id = s.id AND newer.seq > m.seq
               )"
        );
        let result = db
            .query_row(
                &sql,
                params![
                    owner.id.to_string(),
                    owner.workspace_path,
                    owner.created_at,
                    message_id.to_string(),
                    created_at,
                    expected
                ],
                |row| row.get::<_, bool>(0),
            )
            .optional()?;
        Ok(result.unwrap_or(false))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, Role};

    #[test]
    fn saved_reply_checks_exact_visible_primary_latest_row_and_bounded_part_shape() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let input = NewSession::new("/work/mail", "model");
        let owner = repo.create_session(&input).unwrap();
        let text = "shared answer";
        let parts = vec![
            MessagePart::text(text),
            MessagePart::step_meta("model", 1, 2, 0, 0, 0.0),
        ];
        let row = Message::new(owner.id, Role::Assistant, parts.clone(), owner.created_at);
        let current = || {
            repo.matches_saved_reply(&owner, row.id, row.created_at, text)
                .unwrap()
        };
        assert!(!current());
        repo.append_message(&row).unwrap();
        assert!(current());
        for (id, at, shown) in [
            (Uuid::nil(), row.created_at, text),
            (row.id, row.created_at + 1, text),
            (row.id, row.created_at, "second answer"),
        ] {
            assert!(!repo.matches_saved_reply(&owner, id, at, shown).unwrap());
        }
        let mut foreign = owner.clone();
        foreign.workspace_path.push_str("/other");
        assert!(!repo
            .matches_saved_reply(&foreign, row.id, row.created_at, text)
            .unwrap());
        let mut stale = owner.clone();
        stale.created_at += 1;
        assert!(!repo
            .matches_saved_reply(&stale, row.id, row.created_at, text)
            .unwrap());
        let child = repo
            .create_session(&input.with_parent_id(owner.id))
            .unwrap();
        let delegated = Message::new(child.id, Role::Assistant, parts.clone(), row.created_at);
        repo.append_message(&delegated).unwrap();
        assert!(!repo
            .matches_saved_reply(&child, delegated.id, delegated.created_at, text)
            .unwrap());
        assert!(current());
        repo.set_session_archived(owner.id, true).unwrap();
        assert!(!current());
        repo.set_session_archived(owner.id, false).unwrap();
        assert!(current());

        for replacement in [
            vec![MessagePart::text(text)],
            vec![
                MessagePart::text(text),
                MessagePart::reasoning("private", None),
            ],
            vec![
                parts[0].clone(),
                parts[1].clone(),
                MessagePart::image("image/png", "opaque", None),
            ],
            vec![MessagePart::text("x".repeat(16384)), parts[1].clone()],
            vec![
                parts[0].clone(),
                MessagePart::step_meta("y".repeat(16384), 1, 0, 0, 0, 0.0),
            ],
        ] {
            let mut changed = row.clone();
            changed.parts = replacement;
            repo.save_message(&changed).unwrap();
            assert!(!current());
        }
        repo.save_message(&row).unwrap();
        assert!(current());
        for meta in ["{", r#"{"type":"reasoning"}"#] {
            repo.lock()
                .unwrap()
                .execute(
                    "UPDATE message_parts SET payload_json=?1 WHERE message_id=?2 AND seq=1",
                    params![meta, row.id.to_string()],
                )
                .unwrap();
            assert!(!current());
        }
        repo.save_message(&row).unwrap();
        assert!(current());
        let newer = Message::new(owner.id, Role::User, parts, row.created_at);
        repo.append_message(&newer).unwrap();
        assert!(!current());
        assert!(!repo
            .matches_saved_reply(&owner, newer.id, newer.created_at, text)
            .unwrap());
    }
}
