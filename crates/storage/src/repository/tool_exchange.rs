//! A small local projection used to verify a previously observed tool
//! invocation. A chat can contain years of history and binary attachments.
//! Do not fetch any of that just to open a live preview.
use super::{decode_message_rows, Message, Role, SqliteRepository, StorageError};
use uuid::Uuid;

impl SqliteRepository {
    /// Return only the tool parts of one assistant message and its immediately
    /// following result in an unarchived primary chat's current user turn.
    /// Resolve ownership and both sides together, prior to filtering parts.
    /// Never pair across an intervening message, even one with no parts.
    pub fn current_tool_exchange(
        &self,
        workspace: &str,
        session_id: Uuid,
        session_created_at: i64,
        message_id: Uuid,
    ) -> Result<Option<(Message, Message)>, StorageError> {
        let connection = self.lock()?;
        let mut statement=connection.prepare_cached(
            "WITH pair AS (
                SELECT id,role,created_at,seq FROM messages
                WHERE session_id=?1 AND seq >= (
                    SELECT a.seq FROM messages a
                    JOIN sessions s ON a.session_id=s.id
                    WHERE s.id=?1 AND a.id=?2 AND s.workspace_path=?3
                        AND s.created_at=?4 AND s.parent_id IS NULL AND a.role='assistant'
                        AND NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)
                        AND NOT EXISTS(SELECT 1 FROM messages later
                            WHERE later.session_id=?1 AND later.seq>a.seq AND later.role='user')
                ) ORDER BY seq LIMIT 2
            )
            SELECT m.id,m.role,m.created_at,p.kind,p.payload_json
            FROM pair m LEFT JOIN message_parts p ON p.message_id=m.id
                AND p.kind IN ('tool_call','tool_result')
            ORDER BY m.seq,p.seq"
        )?;
        let rows = decode_message_rows(
            session_id,
            &mut statement,
            rusqlite::params![
                session_id.to_string(),
                message_id.to_string(),
                workspace,
                session_created_at
            ],
        )?;
        let mut iter = rows.into_iter();
        Ok(match (iter.next(), iter.next()) {
            (Some(call), Some(result))
                if call.id == message_id
                    && call.role == Role::Assistant
                    && result.role == Role::Tool
                    && !call.parts.is_empty()
                    && !result.parts.is_empty() =>
            {
                Some((call, result))
            }
            _ => None,
        })
    }
}
