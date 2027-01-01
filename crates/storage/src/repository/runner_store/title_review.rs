//! Fence the detached title request, independently of the whole-chat review.
//! Later conversation may continue while the provider works. Only a changed
//! source or a user's title/archive choice cancels the suggestion. Billing
//! belongs to the same session even if its suggestion is discarded.

use crate::repository::{decode_message_rows, StorageError};
use opencode_core::Message;
use rusqlite::{params, types::ValueRef, Connection, Result};
use uuid::Uuid;

pub(super) struct Receipt {
    owner: String,
    revision: String,
}

impl Receipt {
    pub(super) fn capture(db: &Connection, id: Uuid) -> Result<Self> {
        // Install lazily, inside the same writer transaction as the blank
        // title check. There is at most one row per chat across all runners.
        ensure_table(db)?;
        let session = id.to_string();
        let source = source_seq(db, &session)?;
        db.query_row(
            "INSERT INTO runner_title_reviews(session_id,owner,revision,source_seq)
             VALUES(?1,?2,?3,?4)
             ON CONFLICT(session_id) DO UPDATE SET
                revision=CASE WHEN source_seq IS excluded.source_seq THEN coalesce(revision,excluded.revision)
                              ELSE excluded.revision END,
                source_seq=excluded.source_seq
             RETURNING owner,revision",
            params![
                session,
                Uuid::new_v4().to_string(),
                Uuid::new_v4().to_string(),
                source
            ],
            |row| {
                Ok(Self {
                    owner: row.get(0)?,
                    revision: row.get(1)?,
                })
            },
        )
    }

    pub(super) fn owns_charge(&self, db: &Connection, id: Uuid) -> Result<bool> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM runner_title_reviews WHERE session_id=?1 AND owner=?2)",
            params![id.to_string(), self.owner],
            |row| row.get(0),
        )
    }

    pub(super) fn accepts_title(&self, db: &Connection, id: Uuid) -> Result<bool> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM runner_title_reviews WHERE session_id=?1 AND owner=?2
                AND revision=?3 AND source_seq IS NOT NULL)",
            params![id.to_string(), self.owner, self.revision],
            |row| row.get(0),
        )
    }
}

// Match the runner's first nonblank user text or attachment, skipping
// compaction markers. Walk in sequence order and stop at the first hit.
// Borrow text only to check whitespace. Never load attachment bodies.
pub(super) fn source_seq(db: &Connection, session: &str) -> Result<Option<i64>> {
    let mut stmt = db.prepare(
        "SELECT m.seq, CASE WHEN p.kind='text' THEN coalesce(json_extract(p.payload_json,'$.text'),'') END
         FROM messages m CROSS JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1 AND m.role='user' AND p.kind IN ('text','image','document','recording')
         ORDER BY m.seq",
    )?;
    let mut rows = stmt.query([session])?;
    while let Some(row) = rows.next()? {
        let eligible = match row.get_ref(1)? {
            ValueRef::Null => true, // Attachment
            ValueRef::Text(bytes) => std::str::from_utf8(bytes).is_ok_and(|s| !s.trim().is_empty()),
            _ => false,
        };
        if eligible {
            return row.get(0).map(Some);
        }
    }
    Ok(None)
}

/// The source search is an upper bound only. Read the full user prefix
/// under the same ownership transaction, so a stale part kind or an
/// undecodable earlier request cannot select a later private message.
/// Keep unknown roles in the decode path so they still fail closed.
pub(super) fn preview_rows(
    db: &Connection,
    id: Uuid,
) -> std::result::Result<Vec<Message>, StorageError> {
    let session = id.to_string();
    let through = source_seq(db, &session)?.unwrap_or(i64::MAX);
    let mut query = db.prepare(
        "SELECT m.id,m.role,m.created_at,p.kind,p.payload_json
         FROM messages m LEFT JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1 AND m.seq<=?2 AND m.role NOT IN ('assistant','tool','system')
         ORDER BY m.seq,p.seq",
    )?;
    decode_message_rows(id, &mut query, params![session, through])
}

fn ensure_table(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS runner_title_reviews (
            session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            owner TEXT NOT NULL, revision TEXT, source_seq INTEGER
         );
         CREATE TRIGGER IF NOT EXISTS runner_title_owner
         AFTER UPDATE OF id,workspace_path,parent_id,created_at ON sessions
         WHEN NEW.id!=OLD.id OR NEW.workspace_path!=OLD.workspace_path
           OR NEW.parent_id IS NOT OLD.parent_id OR NEW.created_at!=OLD.created_at
         BEGIN DELETE FROM runner_title_reviews WHERE session_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS runner_title_delete
         AFTER DELETE ON sessions
         BEGIN DELETE FROM runner_title_reviews WHERE session_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS runner_title_replace
         AFTER INSERT ON sessions
         BEGIN DELETE FROM runner_title_reviews WHERE session_id=NEW.id; END;
         CREATE TRIGGER IF NOT EXISTS runner_title_rename
         AFTER UPDATE OF title ON sessions WHEN NEW.title!=OLD.title
         BEGIN UPDATE runner_title_reviews SET revision=NULL WHERE session_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS runner_title_archive
         AFTER INSERT ON session_archives WHEN NEW.archived=1
         BEGIN UPDATE runner_title_reviews SET revision=NULL WHERE session_id=NEW.session_id; END;
         CREATE TRIGGER IF NOT EXISTS runner_title_rearchive
         AFTER UPDATE OF archived ON session_archives WHEN NEW.archived=1
         BEGIN UPDATE runner_title_reviews SET revision=NULL WHERE session_id=NEW.session_id; END;",
    )?;
    // Also watch earlier user rows that could become the new first prompt.
    // The parent lookup for a part uses its message's primary key. Cascading
    // deletes are covered by the message trigger even after its row is gone.
    for (op, side) in [
        ("INSERT", "NEW"),
        ("DELETE", "OLD"),
        ("UPDATE", "OLD"),
        ("UPDATE", "NEW"),
    ] {
        db.execute_batch(&format!(
            "CREATE TRIGGER IF NOT EXISTS runner_title_message_{op}_{side}
             AFTER {op} ON messages WHEN {side}.role='user'
             BEGIN UPDATE runner_title_reviews SET revision=NULL
                 WHERE session_id={side}.session_id AND revision IS NOT NULL AND source_seq>={side}.seq;
             END;
             CREATE TRIGGER IF NOT EXISTS runner_title_part_{op}_{side}
             AFTER {op} ON message_parts
             BEGIN UPDATE runner_title_reviews SET revision=NULL
                 WHERE session_id=(SELECT session_id FROM messages WHERE id={side}.message_id AND role='user')
                    AND revision IS NOT NULL AND source_seq>=(SELECT seq FROM messages WHERE id={side}.message_id);
             END;"
        ))?;
    }
    Ok(())
}
