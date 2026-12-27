//! Optional session export selection. Both reads are independent SQLite
//! snapshots. Do not hold a WAL reader while the terminal waits for input.
use super::{
    raw_session, read_user_version, RawSession, SessionRecord, SqliteRepository, StorageError,
    BUSY_TIMEOUT, LATEST_SCHEMA_VERSION,
};
use rusqlite::{Connection, OpenFlags};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

impl SqliteRepository {
    fn export_snapshot(path: &Path) -> Result<Option<Self>, StorageError> {
        if !path.try_exists()? || !fs::symlink_metadata(path)?.is_file() {
            return Ok(None);
        }
        // Avoid applying migrations or creating an empty database on cancel.
        // Plain read-only mode (not immutable) also sees committed WAL frames.
        // Resolve platform aliases in the parent (such as macOS /var),
        // leaving SQLite to reject any replacement link at the final name.
        let Some(name) = path.file_name() else {
            return Ok(None);
        };
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let db = Connection::open_with_flags(
            fs::canonicalize(parent)?.join(name),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(BUSY_TIMEOUT)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; BEGIN DEFERRED")?;
        if read_user_version(&db)? != LATEST_SCHEMA_VERSION {
            return Ok(None);
        }
        Ok(Some(Self {
            connection: Arc::new(Mutex::new(db)),
        }))
    }

    /// Up to 50 recent active primary sessions in one workspace. Selection
    /// reads only bounded metadata, never messages, tools or attachment data.
    pub fn export_candidates(
        path: &Path,
        workspace: &str,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let Some(repo) = Self::export_snapshot(path)? else {
            return Ok(Vec::new());
        };
        let db = repo.lock()?;
        Self::candidate_rows(&db, workspace)
    }

    /// Read the same bounded picker rows when an empty result means success.
    /// A database that cannot be verified is not an empty chat history.
    pub fn verified_export_candidates(
        path: &Path,
        workspace: &str,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let Some((snapshot, mut db)) = crate::stats::snapshot::Snapshot::open(path)? else {
            return Ok(Vec::new());
        };
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        if super::approvals::readonly::entry(Path::new(&wal), false)?
            .is_some_and(|(_, metadata)| metadata.len() > 0)
        {
            super::validate_wal_header(path)?;
        }
        db.busy_timeout(BUSY_TIMEOUT)?;
        let tx = db.transaction()?;
        snapshot.verify(&tx)?;
        super::validate_history(&tx)?;
        if read_user_version(&tx)? != LATEST_SCHEMA_VERSION {
            return Err(super::invalid_history());
        }
        let rows = Self::candidate_rows(&tx, workspace)?;
        if rows.is_empty() {
            // An oversized or malformed row excluded by the metadata limits
            // must not turn an unreadable selection into a successful no-op.
            let active = crate::archive::unarchived_filter(&tx)?;
            let skipped: bool = tx.query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM sessions s
                    WHERE workspace_path=?1 AND parent_id IS NULL {active})"
                ),
                [workspace],
                |row| row.get(0),
            )?;
            if skipped {
                return Err(super::invalid_history());
            }
        }
        snapshot.verify(&tx)?;
        Ok(rows)
    }

    fn candidate_rows(
        db: &Connection,
        workspace: &str,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        let active = crate::archive::unarchived_filter(db)?;
        let mut query = db.prepare(&format!(
            "SELECT id,parent_id,title,workspace_path,mode,model_id,created_at,updated_at
             FROM sessions s WHERE workspace_path=?1 AND parent_id IS NULL {active}
             AND length(CAST(id AS BLOB))<=36 AND length(CAST(mode AS BLOB))<=16
             AND length(CAST(title AS BLOB))<=4096 AND length(CAST(model_id AS BLOB))<=4096
             ORDER BY updated_at DESC,rowid DESC LIMIT 50"
        ))?;
        let rows = query
            .query_map([workspace], raw_session)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(RawSession::into_record).collect()
    }

    /// Recheck the precise visible primary row and its archive state together.
    /// The returned read-only snapshot pins the subsequent export reads to that
    /// instant. Drop it once the payload and any counts have been read.
    pub fn reviewed_export(
        path: &Path,
        workspace: &str,
        expected: &SessionRecord,
    ) -> Result<Option<Self>, StorageError> {
        if workspace.trim().is_empty()
            || workspace != expected.workspace_path
            || expected.parent_id.is_some()
        {
            return Ok(None);
        }
        let Some(repo) = Self::export_snapshot(path)? else {
            return Ok(None);
        };
        if repo.get_session(expected.id)?.as_ref() != Some(expected)
            || repo
                .unarchived_session_owners(&[expected.id], false)?
                .is_empty()
        {
            return Ok(None);
        }
        Ok(Some(repo))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    fn create(repo: &SqliteRepository, name: &str) -> SessionRecord {
        repo.create_session(&NewSession::new("here", "model").with_title(name))
            .unwrap()
    }

    #[test]
    fn verified_candidates_read_committed_wal_and_closed_files_without_creating_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history.db");
        let read = || SqliteRepository::verified_export_candidates(&path, "here");
        assert!(read().unwrap().is_empty());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        let repo = SqliteRepository::open(&path).unwrap();
        repo.lock()
            .unwrap()
            .execute_batch("PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        assert!(read().unwrap().is_empty());
        let row = create(&repo, "Current");
        repo.lock()
            .unwrap()
            .execute_batch("BEGIN IMMEDIATE; DELETE FROM sessions")
            .unwrap();
        assert_eq!(read().unwrap().as_slice(), std::slice::from_ref(&row));
        repo.lock().unwrap().execute_batch("ROLLBACK").unwrap();
        drop(repo);

        let before = fs::read(&path).unwrap();
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert_eq!(read().unwrap(), [row]);
        assert!(
            SqliteRepository::verified_export_candidates(&path, "elsewhere")
                .unwrap()
                .is_empty()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn verified_candidates_do_not_count_unsupported_or_unreadable_history_as_empty() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history.db");
        let read = || SqliteRepository::verified_export_candidates(&path, "here");
        let wal = root.path().join("history.db-wal");
        fs::write(&wal, b"PRIVATE").unwrap();
        assert!(read().is_err());
        assert!(!path.exists());
        assert_eq!(fs::read(&wal).unwrap(), b"PRIVATE");
        fs::remove_file(&wal).unwrap();
        let repo = SqliteRepository::open(&path).unwrap();
        let oversized = create(&repo, &"z".repeat(4097));
        assert!(SqliteRepository::export_candidates(&path, "here")
            .unwrap()
            .is_empty());
        assert!(read().is_err());
        repo.set_session_archived(oversized.id, true).unwrap();
        assert!(read().unwrap().is_empty());
        let visible = create(&repo, "current");
        assert_eq!(read().unwrap(), [visible]);
        repo.lock()
            .unwrap()
            .pragma_update(None, "user_version", LATEST_SCHEMA_VERSION + 1)
            .unwrap();
        drop(repo);
        let before = fs::read(&path).unwrap();
        assert!(read().is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);

        let other = root.path().join("other.db");
        let db = Connection::open(&other).unwrap();
        db.pragma_update(None, "user_version", LATEST_SCHEMA_VERSION)
            .unwrap();
        drop(db);
        assert!(SqliteRepository::verified_export_candidates(&other, "here").is_err());
    }

    #[test]
    fn choices_filter_before_limiting_and_old_rows_do_not_gain_a_new_owner() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("local.db");
        assert!(SqliteRepository::export_candidates(&path, "here")
            .unwrap()
            .is_empty());
        assert!(!path.exists());
        let repo = SqliteRepository::open(&path).unwrap();
        let mut expected = (0..56)
            .map(|i| create(&repo, &format!("prompt {i}")))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .take(50)
            .collect::<Vec<_>>();
        let selected = expected[0].clone();
        let archived = create(&repo, "archived");
        repo.set_session_archived(archived.id, true).unwrap();
        let child = repo
            .create_session(&NewSession::new("here", "model").with_parent_id(selected.id))
            .unwrap();
        let other = repo
            .create_session(&NewSession::new("away", "model"))
            .unwrap();
        create(&repo, &"y".repeat(4097));
        assert_eq!(
            SqliteRepository::export_candidates(&path, "here").unwrap(),
            expected
        );
        for row in [&child, &archived, &other] {
            assert!(SqliteRepository::reviewed_export(&path, "here", row)
                .unwrap()
                .is_none());
        }
        assert!(SqliteRepository::reviewed_export(&path, "away", &selected)
            .unwrap()
            .is_none());
        // Keep an old snapshot alive across a real simultaneous WAL write.
        let snapshot = SqliteRepository::reviewed_export(&path, "here", &selected)
            .unwrap()
            .unwrap();
        assert!(snapshot.delete_session(selected.id).is_err());
        let renamed = repo.update_session_title(selected.id, "updated").unwrap();
        assert_eq!(
            snapshot.get_session(selected.id).unwrap(),
            Some(selected.clone())
        );
        assert!(SqliteRepository::reviewed_export(&path, "here", &selected)
            .unwrap()
            .is_none());
        expected[0] = renamed.clone();
        assert_eq!(
            SqliteRepository::export_candidates(&path, "here").unwrap(),
            expected
        );
        repo.set_session_archived(renamed.id, true).unwrap();
        assert!(SqliteRepository::reviewed_export(&path, "here", &renamed)
            .unwrap()
            .is_none());
        repo.delete_session(renamed.id).unwrap();
        assert!(SqliteRepository::reviewed_export(&path, "here", &renamed)
            .unwrap()
            .is_none());
    }

    #[test]
    fn export_picker_never_migrates_a_legacy_database() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("local.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let row = create(&repo, "saved");
        repo.lock()
            .unwrap()
            .execute("DROP TABLE session_archives", [])
            .unwrap();
        drop(repo);
        let before = fs::read(&path).unwrap();
        #[cfg(unix)]
        {
            let link = root.path().join("alias");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(SqliteRepository::export_candidates(&link, "here")
                .unwrap()
                .is_empty());
            assert!(SqliteRepository::reviewed_export(&link, "here", &row)
                .unwrap()
                .is_none());
        }
        assert_eq!(
            SqliteRepository::export_candidates(&path, "here").unwrap(),
            std::slice::from_ref(&row)
        );
        assert!(SqliteRepository::reviewed_export(&path, "here", &row)
            .unwrap()
            .is_some());
        assert_eq!(fs::read(&path).unwrap(), before);
        let db = Connection::open(&path).unwrap();
        assert!(!db.table_exists(None, "session_archives").unwrap());
        db.pragma_update(None, "user_version", LATEST_SCHEMA_VERSION + 1)
            .unwrap();
        assert!(SqliteRepository::export_candidates(&path, "here")
            .unwrap()
            .is_empty());
        assert!(SqliteRepository::reviewed_export(&path, "here", &row)
            .unwrap()
            .is_none());
    }
}
