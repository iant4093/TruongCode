//! A turn can outlive a rewind performed by another process. Bind only to
//! its own submitted user row. Later prompts, compaction summaries and
//! title/model updates leave a live turn intact.

use super::{changed, storage, AgentError, Message, SqliteRepository};
use opencode_core::Role;
use rusqlite::{params, Connection};
use uuid::Uuid;

// A cancelled process cannot run Drop. Keep a bounded tail even after
// repeated crashes. Losing a receipt always fails closed.
const LIMIT: i64 = 4096;

pub(super) struct Review {
    pub(super) session: Uuid,
    token: String,
    repository: SqliteRepository,
}

impl Review {
    pub(super) fn capture(
        db: &Connection,
        repository: &SqliteRepository,
        prompt: &Message,
    ) -> Result<Self, AgentError> {
        if prompt.role != Role::User || prompt.id.is_nil() {
            return Err(changed());
        }
        let id = prompt.id.to_string();
        let session = prompt.session_id.to_string();
        let owned = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM messages WHERE id=?1 AND session_id=?2
                  AND role='user' AND created_at=?3)",
                params![id, session, prompt.created_at],
                |r| r.get::<_, bool>(0),
            )
            .map_err(storage)?;
        if !owned || !matches_saved_parts(db, &id, prompt)? {
            return Err(changed());
        }

        ensure_table(db).map_err(storage)?;
        let token = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO runner_turn_reviews(token,session_id,message_id) VALUES(?1,?2,?3)",
            params![token, session, id],
        )
        .map_err(storage)?;
        db.execute(
            "DELETE FROM runner_turn_reviews WHERE rowid <
                (SELECT rowid FROM runner_turn_reviews ORDER BY rowid DESC LIMIT 1 OFFSET ?1)",
            [LIMIT - 1],
        )
        .map_err(storage)?;
        Ok(Self {
            session: prompt.session_id,
            token,
            repository: repository.clone(),
        })
    }

    pub(super) fn check(&self, db: &Connection) -> Result<(), AgentError> {
        let owned = db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM runner_turn_reviews WHERE token=?1 AND session_id=?2)",
            )
            .map_err(storage)?
            .query_row(params![self.token, self.session.to_string()], |r| {
                r.get::<_, bool>(0)
            })
            .map_err(storage)?;
        if owned {
            Ok(())
        } else {
            Err(changed())
        }
    }
}

impl Drop for Review {
    fn drop(&mut self) {
        // Reuse the repository's checked, zero-wait connection guard. This
        // cleanup can race another client or happen on cancellation while the
        // connection is busy. A missed cleanup cannot authorize a future turn.
        let _ = self.repository.picker_read(|db| {
            db.execute(
                "DELETE FROM runner_turn_reviews WHERE token=?1",
                [&self.token],
            )?;
            Ok(())
        });
    }
}

// Compare exactly once, immediately after the submitter's own commit. Even
// identical IDs and dates are insufficient for an in-place part replacement.
// Subsequent checks need only the token index, never transcript bytes.
fn matches_saved_parts(db: &Connection, id: &str, prompt: &Message) -> Result<bool, AgentError> {
    let mut stmt = db
        .prepare_cached(
            "SELECT seq,kind,payload_json FROM message_parts WHERE message_id=?1 ORDER BY seq",
        )
        .map_err(storage)?;
    let mut rows = stmt.query([id]).map_err(storage)?;
    for (seq, part) in (0_i64..).zip(&prompt.parts) {
        let Some(row) = rows.next().map_err(storage)? else {
            return Ok(false);
        };
        if row.get::<_, i64>(0).map_err(storage)? != seq
            || row.get_ref(1).map_err(storage)?.as_str().ok() != Some(part.kind())
            || row.get_ref(2).map_err(storage)?.as_str().ok()
                != Some(serde_json::to_string(part).map_err(storage)?.as_str())
        {
            return Ok(false);
        }
    }
    Ok(rows.next().map_err(storage)?.is_none())
}

fn ensure_table(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS runner_turn_reviews(
            token TEXT PRIMARY KEY NOT NULL,
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE
         );
         CREATE INDEX IF NOT EXISTS runner_turn_message ON runner_turn_reviews(message_id);
         CREATE INDEX IF NOT EXISTS runner_turn_owner ON runner_turn_reviews(session_id);
         CREATE TRIGGER IF NOT EXISTS runner_turn_move
         AFTER UPDATE OF id,workspace_path,parent_id,created_at ON sessions
         WHEN NEW.id!=OLD.id OR NEW.workspace_path!=OLD.workspace_path
           OR NEW.parent_id IS NOT OLD.parent_id OR NEW.created_at!=OLD.created_at
         BEGIN DELETE FROM runner_turn_reviews WHERE session_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS runner_turn_delete
         AFTER DELETE ON sessions
         BEGIN DELETE FROM runner_turn_reviews WHERE session_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS runner_turn_replace
         AFTER INSERT ON sessions
         BEGIN DELETE FROM runner_turn_reviews WHERE session_id=NEW.id; END;",
    )?;
    // Include both sides of part moves and INSERT OR REPLACE even when
    // another SQLite client has disabled recursive or foreign-key deletes.
    for (op, side) in [
        ("INSERT", "NEW"),
        ("DELETE", "OLD"),
        ("UPDATE", "OLD"),
        ("UPDATE", "NEW"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS runner_turn_message_{op}_{side}
             AFTER {op} ON messages
             BEGIN DELETE FROM runner_turn_reviews WHERE message_id={side}.id; END;
             CREATE TRIGGER IF NOT EXISTS runner_turn_part_{op}_{side}
             AFTER {op} ON message_parts
             BEGIN DELETE FROM runner_turn_reviews WHERE message_id={side}.message_id; END;"
        ))?;
    }
    Ok(())
}
