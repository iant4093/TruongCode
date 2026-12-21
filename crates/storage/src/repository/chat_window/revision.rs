//! A cheap invalidation fence for a text-only window. Covers unseen history
//! (including attachments and messages before the visible slice) without
//! reading payloads or duplicating them into the window process.
//!
//! Only a client preparing an idle primary for input creates a row. The
//! first change removes it. Other sessions never acquire a revision here.

use super::{SqliteRepository, StorageError};
use rusqlite::{Connection, OptionalExtension};
use uuid::Uuid;

pub(in crate::repository) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS chat_window_reviews (
            session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            revision TEXT NOT NULL
         );
         CREATE TRIGGER IF NOT EXISTS chat_window_review_identity
         AFTER UPDATE OF workspace_path,parent_id,created_at,model_id,mode ON sessions
         WHEN NEW.workspace_path!=OLD.workspace_path OR NEW.parent_id IS NOT OLD.parent_id
            OR NEW.created_at!=OLD.created_at OR NEW.model_id!=OLD.model_id OR NEW.mode!=OLD.mode
         BEGIN DELETE FROM chat_window_reviews WHERE session_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS chat_window_review_archived
         AFTER INSERT ON session_archives WHEN NEW.archived=1
         BEGIN DELETE FROM chat_window_reviews WHERE session_id=NEW.session_id; END;
         CREATE TRIGGER IF NOT EXISTS chat_window_review_rearchived
         AFTER UPDATE OF archived ON session_archives WHEN NEW.archived=1
         BEGIN DELETE FROM chat_window_reviews WHERE session_id=NEW.session_id; END;",
    )?;
    // Only trusted constants form these DDL statements. Look up a part's
    // parent by primary key. Cascading deletes are caught on messages.
    for (op, side) in [
        ("INSERT", "NEW"),
        ("DELETE", "OLD"),
        ("UPDATE", "OLD"),
        ("UPDATE", "NEW"),
    ] {
        for (table, owner) in [
            ("messages", format!("{side}.session_id")),
            ("session_agents", format!("{side}.session_id")),
            ("session_efforts", format!("{side}.session_id")),
            ("session_cwd", format!("{side}.session_id")),
            ("session_manual_cwd", format!("{side}.session_id")),
            (
                "message_parts",
                format!("(SELECT session_id FROM messages WHERE id={side}.message_id)"),
            ),
        ] {
            db.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS chat_window_review_{table}_{op}_{side}
                 AFTER {op} ON {table} WHEN EXISTS(SELECT 1 FROM chat_window_reviews)
                 BEGIN DELETE FROM chat_window_reviews WHERE session_id={owner}; END;"
            ))?;
        }
    }
    Ok(())
}

pub(super) fn current(db: &Connection, id: Uuid) -> Result<Option<Uuid>, StorageError> {
    let value: Option<String> = db
        .query_row(
            "SELECT revision FROM chat_window_reviews WHERE session_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    value
        .map(|text| crate::repository::parse_uuid("chat_window_reviews.revision", &text))
        .transpose()
}

pub(super) fn review(db: &Connection, id: Uuid) -> Result<Option<Uuid>, StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(None);
    }
    if let Some(revision) = current(db, id)? {
        return Ok(Some(revision));
    }
    let revision = Uuid::new_v4();
    db.execute(
        "INSERT INTO chat_window_reviews(session_id,revision) VALUES(?1,?2)",
        (id.to_string(), revision.to_string()),
    )?;
    Ok(Some(revision))
}

impl SqliteRepository {
    /// Check the same idle snapshot again without loading any history.
    pub fn chat_window_review_matches(
        &self,
        session_id: Uuid,
        revision: Uuid,
    ) -> Result<bool, StorageError> {
        let db = self.lock()?;
        if !db.table_exists(None, "chat_window_reviews")? {
            return Ok(false);
        }
        Ok(current(&db, session_id)? == Some(revision))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, Role};

    #[test]
    fn review_changes_on_committed_rewrites_even_when_ids_and_timestamps_repeat() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state.sqlite");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let session = db.create_session(&NewSession::new("/p", "model")).unwrap();
        let id = session.id;
        let second = db.create_session(&NewSession::new("/p", "model")).unwrap();
        let snapshot = || {
            db.review_chat_window(id, "/p", session.created_at)
                .unwrap()
                .unwrap()
                .revision
                .unwrap()
        };
        let matches = |old| db.chat_window_review_matches(id, old).unwrap();
        assert!(db
            .chat_window_history(id, "/p", session.created_at)
            .unwrap()
            .unwrap()
            .revision
            .is_none());
        let empty = snapshot();
        assert_eq!(empty, snapshot());
        other
            .append_message(&Message::text(second.id, Role::User, "different", 1))
            .unwrap();
        assert!(matches(empty));
        let mut m = Message::text(id, Role::User, "first", 1);
        other.append_message(&m).unwrap();
        assert!(!matches(empty));
        let first = snapshot();
        m.parts = Message::text(id, Role::User, "third", 1).parts;
        other.save_message(&m).unwrap();
        assert!(!matches(first));
        let after = snapshot();
        {
            let mut raw = other.lock().unwrap();
            let tx = raw.transaction().unwrap();
            tx.execute("UPDATE message_parts SET payload_json=replace(payload_json,'third','newer') WHERE message_id=?1",[m.id.to_string()]).unwrap();
            tx.rollback().unwrap();
        }
        assert!(matches(after));
        other.lock().unwrap().execute("UPDATE message_parts SET payload_json=replace(payload_json,'third','newer') WHERE message_id=?1",[m.id.to_string()]).unwrap();
        assert!(!matches(after));
        let rewritten = snapshot();
        other
            .lock()
            .unwrap()
            .execute("DELETE FROM messages WHERE id=?1", [m.id.to_string()])
            .unwrap();
        assert!(!matches(rewritten));
        let cleared = snapshot();
        other
            .lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET workspace_path='/q' WHERE id=?1",
                [id.to_string()],
            )
            .unwrap();
        other
            .lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET workspace_path='/p' WHERE id=?1",
                [id.to_string()],
            )
            .unwrap();
        assert!(!matches(cleared));
        let moved = snapshot();
        assert_ne!(moved, cleared);
        other.delete_session(id).unwrap();
        assert!(!matches(moved));
    }
}
