//! Session-owned, already-redacted result text. No user-supplied path is
//! opened, and neither a reused provider call ID nor a fork grants access.

use crate::repository::{SqliteRepository, StorageError};
use opencode_core::now_millis;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

pub(crate) const TTL_MS: i64 = 24 * 60 * 60 * 1000;
pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_ROWS: i64 = 512;
pub(crate) const TOTAL_BYTES: i64 = 64 * 1024 * 1024;

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tool_output_cache (
         id TEXT PRIMARY KEY NOT NULL, owner TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
         workspace TEXT NOT NULL, created_at INTEGER NOT NULL, bytes INTEGER NOT NULL, body TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS idx_tool_output_owner ON tool_output_cache(owner);")?;
    // Even a DELETE that matches nothing reserves SQLite's only writer.
    // Keep opening an up-to-date history read-only when no rows expired.
    let cutoff = now_millis() - TTL_MS;
    let expired: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM tool_output_cache WHERE created_at<=?1)",
        [cutoff],
        |row| row.get(0),
    )?;
    if expired {
        db.execute(
            "DELETE FROM tool_output_cache WHERE created_at<=?1",
            [cutoff],
        )?;
    }
    Ok(())
}

impl SqliteRepository {
    /// Look up one ordinary successful read in the result immediately
    /// following this assistant message. Call IDs alone can be reused across
    /// requests. Only the live reader holds the matching content hash.
    pub fn previous_read_output(
        &self,
        workspace: &str,
        session: Uuid,
        assistant: Uuid,
        call: &str,
    ) -> Result<Option<String>, StorageError> {
        let db = self.lock()?;
        let mut statement = db.prepare_cached(
            "SELECT json_extract(p.payload_json,'$.output')
             FROM messages a JOIN sessions s ON s.id=a.session_id
             JOIN messages r ON r.session_id=a.session_id AND r.seq=a.seq+1
             JOIN message_parts p ON p.message_id=r.id
             WHERE s.workspace_path=?1 AND s.id=?2 AND a.id=?3
               AND a.role='assistant' AND r.role='tool' AND p.kind='tool_result'
               AND length(CAST(p.payload_json AS BLOB))<=524288
               AND json_extract(p.payload_json,'$.type')='tool_result'
               AND json_extract(p.payload_json,'$.name')='read'
               AND json_extract(p.payload_json,'$.call_id')=?4
               AND json_extract(p.payload_json,'$.is_error')=0
               AND json_extract(p.payload_json,'$.truncated')=0
               AND coalesce(json_extract(p.payload_json,'$.cancelled'),0)=0
             LIMIT 2",
        )?;
        let mut rows = statement.query(params![
            workspace,
            session.to_string(),
            assistant.to_string(),
            call
        ])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let output: String = row.get(0)?;
        Ok((rows.next()?.is_none()).then_some(output))
    }

    /// Look up only the author's own bounded write, paired with the next
    /// complete successful result for that exact call. The caller must also
    /// match a live receipt and the committed bytes before using the text.
    /// Skip the batch if a call or result is too large to rule out duplicates.
    pub fn previous_write_input(
        &self,
        workspace: &str,
        session: Uuid,
        assistant: Uuid,
        call: &str,
        path: &str,
    ) -> Result<Option<String>, StorageError> {
        let db = self.lock()?;
        let mut statement = db.prepare_cached(
            "SELECT CASE WHEN json_extract(c.payload_json,'$.name')='write'
                      AND json_extract(c.payload_json,'$.type')='tool_call'
                      AND json_extract(c.payload_json,'$.arguments.path')=?5
                      AND json_type(c.payload_json,'$.arguments.content')='text'
                      AND json_extract(p.payload_json,'$.type')='tool_result'
                      AND json_extract(p.payload_json,'$.name')='write'
                      AND json_extract(p.payload_json,'$.is_error')=0
                      AND json_extract(p.payload_json,'$.truncated')=0
                      AND coalesce(json_extract(p.payload_json,'$.cancelled'),0)=0
                    THEN json_extract(c.payload_json,'$.arguments.content') END
               FROM messages a JOIN sessions s ON s.id=a.session_id
               JOIN message_parts c ON c.message_id=a.id
               JOIN messages r ON r.session_id=a.session_id AND r.seq=a.seq+1
               JOIN message_parts p ON p.message_id=r.id
              WHERE s.workspace_path=?1 AND s.id=?2 AND a.id=?3
                AND a.role='assistant' AND r.role='tool'
                AND c.kind='tool_call' AND p.kind='tool_result'
                AND NOT EXISTS (
                    SELECT 1 FROM message_parts other
                     WHERE other.message_id IN (a.id,r.id)
                       AND other.kind IN ('tool_call','tool_result')
                       AND length(CAST(other.payload_json AS BLOB))>524288
                )
                AND json_extract(c.payload_json,'$.call_id')=?4
                AND json_extract(p.payload_json,'$.call_id')=?4
              LIMIT 2",
        )?;
        let mut rows = statement.query(params![
            workspace,
            session.to_string(),
            assistant.to_string(),
            call,
            path
        ])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let source: Option<String> = row.get(0)?;
        if rows.next()?.is_some() {
            return Ok(None);
        }
        Ok(source.filter(|value| value.len() <= opencode_core::agent::MAX_TOOL_OUTPUT_BYTES))
    }

    /// Cache an already-redacted tool result against its persisted assistant.
    pub fn cache_output(
        &self,
        workspace: &str,
        session: Uuid,
        owner: Uuid,
        body: &str,
    ) -> Result<Option<Uuid>, StorageError> {
        if body.len() > MAX_BYTES || body.is_empty() {
            return Ok(None);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let id = Uuid::new_v4();
        let now = now_millis();
        let changed = tx.execute(
            "INSERT INTO tool_output_cache(id,owner,workspace,created_at,bytes,body)
             SELECT ?1,m.id,?2,?3,?4,?5 FROM messages m JOIN sessions s ON m.session_id=s.id
             WHERE m.id=?6 AND s.id=?7 AND s.workspace_path=?2 AND m.role='assistant'",
            params![
                id.to_string(),
                workspace,
                now,
                body.len() as i64,
                body,
                owner.to_string(),
                session.to_string()
            ],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        tx.execute(
            "DELETE FROM tool_output_cache WHERE created_at<=?1",
            [now - TTL_MS],
        )?;
        tx.execute(
            "DELETE FROM tool_output_cache WHERE rowid IN (
                 SELECT r FROM (SELECT rowid AS r, sum(bytes) OVER (ORDER BY rowid DESC) AS used,
                 row_number() OVER (ORDER BY rowid DESC) AS rank FROM tool_output_cache)
                 WHERE used>?1 OR rank>?2)",
            [TOTAL_BYTES, MAX_ROWS],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }

    /// A handle is valid only in the original workspace and session, while
    /// its message still exists and it is younger than the retention limit.
    pub fn cached_output(
        &self,
        workspace: &str,
        session: Uuid,
        id: Uuid,
    ) -> Result<Option<String>, StorageError> {
        Ok(self
            .lock()?
            .query_row(
                "SELECT c.body FROM tool_output_cache c JOIN messages m ON m.id=c.owner
             JOIN sessions s ON s.id=m.session_id
             WHERE c.id=?1 AND c.workspace=?2 AND s.workspace_path=?2 AND s.id=?3
             AND c.created_at>?4 AND c.bytes<=?5",
                params![
                    id.to_string(),
                    workspace,
                    session.to_string(),
                    now_millis() - TTL_MS,
                    MAX_BYTES as i64
                ],
                |row| row.get(0),
            )
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, Role};

    #[test]
    fn handles_require_the_original_workspace_session_and_message_and_expire() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let a = db.create_session(&NewSession::new("w", "m")).unwrap().id;
        let b = db.create_session(&NewSession::new("w", "m")).unwrap().id;
        let owner = Message::text(a, Role::Assistant, "tool", 1);
        db.save_message(&owner).unwrap();
        let save = |value| db.cache_output("w", a, owner.id, value).unwrap().unwrap();
        let first = save("one");
        let other = save("two");
        assert_ne!(first, other);
        assert_eq!(
            db.cached_output("w", a, first).unwrap().as_deref(),
            Some("one")
        );
        assert!(db.cached_output("w", b, first).unwrap().is_none());
        assert!(db.cached_output("other", a, first).unwrap().is_none());
        assert!(db
            .cache_output("w", b, owner.id, "wrong")
            .unwrap()
            .is_none());
        assert!(db
            .cache_output("w", a, owner.id, &"x".repeat(MAX_BYTES + 1))
            .unwrap()
            .is_none());
        db.lock()
            .unwrap()
            .execute(
                "UPDATE tool_output_cache SET created_at=0 WHERE id=?1",
                [other.to_string()],
            )
            .unwrap();
        assert!(db.cached_output("w", a, other).unwrap().is_none());
        db.delete_session(a).unwrap();
        let count: i64 = db
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM tool_output_cache", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
