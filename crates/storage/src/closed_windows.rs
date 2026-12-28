//! Small local history of explicitly dismissed chat windows. Session state
//! stays in its original tables. No extra path, title or transcript copies.

use crate::repository::{session_key, SqliteRepository, StorageError};
use opencode_core::now_millis;
use rusqlite::{params, Connection};
use uuid::Uuid;

const AGE: i64 = 7 * 24 * 60 * 60 * 1000;

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS closed_chat_windows (
                receipt TEXT PRIMARY KEY NOT NULL,
                session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE,
                project BLOB NOT NULL,
                created_at INTEGER NOT NULL,
                closed_at INTEGER NOT NULL,
                placement TEXT CHECK(length(CAST(placement AS BLOB))<=512)
             );
             CREATE TRIGGER IF NOT EXISTS forget_moved_window
             AFTER UPDATE OF workspace_path,parent_id,created_at ON sessions
             WHEN OLD.workspace_path!=NEW.workspace_path OR OLD.created_at!=NEW.created_at
                OR NEW.parent_id IS NOT NULL
             BEGIN DELETE FROM closed_chat_windows WHERE session_id=OLD.id; END;
             CREATE TRIGGER IF NOT EXISTS forget_archived_window
             AFTER INSERT ON session_archives WHEN NEW.archived=1
             BEGIN DELETE FROM closed_chat_windows WHERE session_id=NEW.session_id; END;
             CREATE TRIGGER IF NOT EXISTS forget_rearchived_window
             AFTER UPDATE OF archived ON session_archives WHEN NEW.archived=1
             BEGIN DELETE FROM closed_chat_windows WHERE session_id=NEW.session_id; END;",
        )?;
        // Avoid taking the SQLite writer lock on every client startup.
        let now = now_millis();
        if db.query_row(
            "SELECT EXISTS(SELECT 1 FROM closed_chat_windows WHERE closed_at<=?1 OR closed_at>?2)
             OR EXISTS(SELECT 1 FROM closed_chat_windows LIMIT 1 OFFSET 10)",
            (now.saturating_sub(AGE), now),
            |r| r.get::<_, bool>(0),
        )? {
            prune(db, now)?;
        }
    }
    Ok(())
}

fn prune(db: &Connection, now: i64) -> Result<(), StorageError> {
    db.execute(
        "DELETE FROM closed_chat_windows WHERE closed_at<=?1 OR closed_at>?2",
        (now.saturating_sub(AGE), now),
    )?;
    db.execute(
        "DELETE FROM closed_chat_windows WHERE rowid IN (
        SELECT rowid FROM closed_chat_windows ORDER BY closed_at DESC,rowid DESC LIMIT -1 OFFSET 10
    )",
        [],
    )?;
    Ok(())
}

/// A verified reopen candidate. Only the opaque receipt goes to the main UI.
pub struct ClosedChatWindow {
    /// Fresh ID issued on every individual close.
    pub receipt: Uuid,
    /// The associated chat.
    pub session_id: Uuid,
    /// Original workspace, read from the current session row.
    pub workspace_path: String,
    /// Session birth time, in epoch milliseconds.
    pub created_at: i64,
    /// Optional bounded native geometry record.
    pub placement: Option<String>,
}

impl SqliteRepository {
    /// Remember a genuine close only while the same primary session is live.
    pub fn remember_chat_window(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
        placement: Option<&str>,
    ) -> Result<Option<Uuid>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let now = now_millis();
        let receipt = Uuid::new_v4();
        let saved=tx.execute(
            "INSERT OR REPLACE INTO closed_chat_windows
             (receipt,session_id,project,created_at,closed_at,placement)
             SELECT ?1,s.id,?2,s.created_at,?3,?4 FROM sessions s
             WHERE s.id=?5 AND s.workspace_path=?6 AND s.created_at=?7 AND s.parent_id IS NULL
               AND NOT EXISTS(SELECT 1 FROM session_archives a WHERE a.session_id=s.id AND a.archived=1)",
            params![receipt.to_string(),blake3::hash(workspace.as_bytes()).as_bytes().as_slice(),now,
                placement.filter(|p|p.len()<=512),id.to_string(),workspace,created_at])?;
        prune(&tx, now)?;
        tx.commit()?;
        Ok((saved == 1).then_some(receipt))
    }

    /// Return at most ten revalidated identities, newest first. Reads never
    /// consume a receipt. A transient window creation failure can be retried.
    pub fn recent_chat_windows(&self) -> Result<Vec<ClosedChatWindow>, StorageError> {
        let db = self.lock()?;
        if !db.table_exists(None, "closed_chat_windows")? {
            return Ok(Vec::new());
        }
        let now = now_millis();
        let mut query=db.prepare(
            "SELECT w.receipt,s.id,s.workspace_path,s.created_at,w.placement,w.project
             FROM closed_chat_windows w JOIN sessions s ON s.id=w.session_id
             WHERE w.closed_at>?1 AND w.closed_at<=?2 AND s.created_at=w.created_at AND s.parent_id IS NULL
             AND NOT EXISTS(SELECT 1 FROM session_archives a WHERE a.session_id=s.id AND a.archived=1)
             ORDER BY w.closed_at DESC,w.rowid DESC LIMIT 10",
        )?;
        let mut rows = query.query((now.saturating_sub(AGE), now))?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(2)?;
            let hash: Vec<u8> = row.get(5)?;
            if blake3::hash(path.as_bytes()).as_bytes().as_slice() != hash {
                continue;
            }
            let Ok(receipt) = session_key("closed_chat_windows.receipt", &row.get::<_, String>(0)?)
            else {
                continue;
            };
            result.push(ClosedChatWindow {
                receipt,
                session_id: session_key("sessions.id", &row.get::<_, String>(1)?)?,
                workspace_path: path,
                created_at: row.get(3)?,
                placement: row.get(4)?,
            });
        }
        Ok(result)
    }

    /// A late undo cannot consume a new receipt issued for the same session.
    pub fn consume_chat_window(&self, receipt: Uuid) -> Result<bool, StorageError> {
        let db = self.lock()?;
        let now = now_millis();
        Ok(db.execute(
            "DELETE FROM closed_chat_windows WHERE receipt=?1 AND closed_at>?2 AND closed_at<=?3",
            (receipt.to_string(), now.saturating_sub(AGE), now),
        )? == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    #[test]
    fn recent_windows_never_replace_a_session_key_with_another_chats_uuid() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db
            .create_session(&NewSession::new("/work", "model"))
            .unwrap();
        let receipt = db
            .remember_chat_window(row.id, "/work", row.created_at, None)
            .unwrap()
            .unwrap();
        for alias in [
            row.id.simple().to_string(),
            Uuid::nil().to_string(),
            "PRIVATE_WINDOW_ID".into(),
        ] {
            {
                let conn = db.lock().unwrap();
                conn.execute(
                    "INSERT INTO sessions SELECT ?1,parent_id,title,workspace_path,mode,model_id,created_at,updated_at
                     FROM sessions WHERE id=?2", [&alias,&row.id.to_string()]).unwrap();
                conn.execute("UPDATE closed_chat_windows SET session_id=?1", [&alias])
                    .unwrap();
            }
            let Err(error) = db.recent_chat_windows() else {
                panic!("expected invalid window identity")
            };
            assert!(!error.to_string().contains(&alias));
            let conn = db.lock().unwrap();
            assert_eq!(
                conn.execute(
                    "UPDATE closed_chat_windows SET session_id=?1 WHERE session_id=?2",
                    [row.id.to_string(), alias]
                )
                .unwrap(),
                1
            );
        }
        let recent = db.recent_chat_windows().unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].receipt, receipt);
        assert_eq!(recent[0].session_id, row.id);
    }

    #[test]
    fn recent_windows_skip_alias_nil_and_broken_receipts_without_consuming_them() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let save = || {
            let row = db
                .create_session(&NewSession::new("/work", "model"))
                .unwrap();
            let receipt = db
                .remember_chat_window(row.id, "/work", row.created_at, None)
                .unwrap()
                .unwrap();
            (receipt, row.id)
        };
        let exact = save();
        for invalid in [
            exact.0.simple().to_string(),
            Uuid::nil().to_string(),
            "PRIVATE_RECEIPT".into(),
        ] {
            let (issued, _) = save();
            assert_eq!(
                db.lock()
                    .unwrap()
                    .execute(
                        "UPDATE closed_chat_windows SET receipt=?1 WHERE receipt=?2",
                        [invalid, issued.to_string()],
                    )
                    .unwrap(),
                1
            );
        }
        let other = save();
        for _ in 0..2 {
            let rows = db.recent_chat_windows().unwrap();
            assert_eq!(
                rows.iter()
                    .map(|r| (r.receipt, r.session_id))
                    .collect::<Vec<_>>(),
                [other, exact]
            );
        }
        assert_eq!(
            db.lock()
                .unwrap()
                .query_row("SELECT count(*) FROM closed_chat_windows", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            5
        );
    }

    #[test]
    fn closed_windows_are_bounded_expire_survive_reopen_and_use_single_use_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("db");
        let db = SqliteRepository::open(&path).unwrap();
        let mut handles = Vec::new();
        for _ in 0..12 {
            let row = db
                .create_session(&NewSession::new("/work", "model"))
                .unwrap();
            let receipt = db
                .remember_chat_window(row.id, "/work", row.created_at, Some("{}"))
                .unwrap()
                .unwrap();
            handles.push((receipt, row.id, row.created_at));
        }
        drop(db);
        let db = SqliteRepository::open(&path).unwrap();
        let latest = db.recent_chat_windows().unwrap();
        assert_eq!(latest.len(), 10);
        assert_eq!(latest[0].receipt, handles[11].0);
        assert_eq!(latest[0].placement.as_deref(), Some("{}"));
        assert!(!db.consume_chat_window(handles[0].0).unwrap());
        let (stale, id, birth) = handles[4];
        let current = db
            .remember_chat_window(id, "/work", birth, Some(&"x".repeat(513)))
            .unwrap()
            .unwrap();
        assert!(!db.consume_chat_window(stale).unwrap());
        let latest = db.recent_chat_windows().unwrap();
        assert_eq!(latest[0].receipt, current);
        assert!(latest[0].placement.is_none());
        assert!(db.consume_chat_window(current).unwrap());
        assert!(!db.consume_chat_window(current).unwrap());
        db.lock()
            .unwrap()
            .execute(
                "UPDATE closed_chat_windows SET closed_at=?1",
                [now_millis() - AGE],
            )
            .unwrap();
        assert!(db.recent_chat_windows().unwrap().is_empty());
        assert!(!db.consume_chat_window(handles[11].0).unwrap());
        drop(db);
        let db = SqliteRepository::open(path).unwrap();
        assert_eq!(
            db.lock()
                .unwrap()
                .query_row("SELECT count(*) FROM closed_chat_windows", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn archive_move_reparent_and_delete_revoke_reopen_even_after_return() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db
            .create_session(&NewSession::new("/work", "model"))
            .unwrap();
        let other = db
            .create_session(&NewSession::new("/work", "model"))
            .unwrap();
        let worker = db
            .create_session(&NewSession::new("/work", "model").with_parent_id(row.id))
            .unwrap();
        let save = || {
            db.remember_chat_window(row.id, "/work", row.created_at, None)
                .unwrap()
        };
        assert!(db
            .remember_chat_window(worker.id, "/work", worker.created_at, None)
            .unwrap()
            .is_none());
        assert!(db
            .remember_chat_window(row.id, "/elsewhere", row.created_at, None)
            .unwrap()
            .is_none());
        assert!(db
            .remember_chat_window(row.id, "/work", row.created_at + 1, None)
            .unwrap()
            .is_none());
        for _ in 0..2 {
            assert!(save().is_some());
            db.set_session_archived(row.id, true).unwrap();
            assert!(save().is_none());
            db.set_session_archived(row.id, false).unwrap();
            assert!(db.recent_chat_windows().unwrap().is_empty());
        }
        assert!(save().is_some());
        db.move_session_to_workspace(row.id, "/other").unwrap();
        db.move_session_to_workspace(row.id, "/work").unwrap();
        assert!(db.recent_chat_windows().unwrap().is_empty());
        assert!(save().is_some());
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET parent_id=?1 WHERE id=?2",
                (other.id.to_string(), row.id.to_string()),
            )
            .unwrap();
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET parent_id=NULL WHERE id=?1",
                [row.id.to_string()],
            )
            .unwrap();
        assert!(db.recent_chat_windows().unwrap().is_empty());
        assert!(save().is_some());
        db.delete_session(row.id).unwrap();
        assert!(db.recent_chat_windows().unwrap().is_empty());
        assert!(save().is_none());
    }
}
