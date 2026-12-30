//! Optional session export selection. Both reads are independent SQLite
//! snapshots. Do not hold a WAL reader while the terminal waits for input.
use super::{
    raw_session, read_user_version, RawSession, SessionRecord, SqliteRepository, StorageError,
    BUSY_TIMEOUT, LATEST_SCHEMA_VERSION,
};
use crate::stats::snapshot::Snapshot;
use rusqlite::{Connection, OpenFlags};
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
};

// The picker and the final export make separate, short reads. A
// closed WAL database must not grow journal files because it was read.
pub(super) fn verified_reader(path: &Path) -> Result<Option<(Snapshot, Connection)>, StorageError> {
    let Some((snapshot, db)) = Snapshot::open(path)? else {
        return Ok(None);
    };
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if super::approvals::readonly::entry(Path::new(&wal), false)?
        .is_some_and(|(_, metadata)| metadata.len() > 0)
    {
        super::validate_wal_header(path)?;
    }
    db.busy_timeout(BUSY_TIMEOUT)?;
    db.execute_batch("BEGIN DEFERRED")?;
    snapshot.verify(&db)?;
    super::validate_history(&db)?;
    if read_user_version(&db)? != LATEST_SCHEMA_VERSION {
        return Err(super::invalid_history());
    }
    Ok(Some((snapshot, db)))
}

/// A bounded list and its origin, with no open connection while the user chooses.
pub struct ExportCandidates {
    source: Snapshot,
    rows: Vec<SessionRecord>,
}

impl ExportCandidates {
    /// Missing profiles yield None. Invalid stores are never empty results.
    pub fn read(path: &Path, workspace: &str) -> Result<Option<Self>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let Some((snapshot, db)) = verified_reader(path)? else {
            return Ok(None);
        };
        let rows = SqliteRepository::candidate_rows(&db, workspace)?;
        if rows.is_empty() {
            // An oversized or malformed row excluded by the metadata limits
            // must not turn an unreadable selection into a successful no-op.
            let active = crate::archive::unarchived_filter(&db)?;
            let skipped: bool = db.query_row(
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
        snapshot.verify(&db)?;
        Ok(Some(Self {
            source: snapshot,
            rows,
        }))
    }

    /// Exact rows displayed by the calling picker or latest-chat selector.
    pub fn rows(&self) -> &[SessionRecord] {
        &self.rows
    }

    /// Reopen only the same database and an unchanged, active selection.
    pub fn reviewed(
        &self,
        path: &Path,
        workspace: &str,
        expected: &SessionRecord,
    ) -> Result<Option<ExportReader>, StorageError> {
        if !self.rows.contains(expected) {
            return Ok(None);
        }
        Ok(ExportReader::reviewed(path, workspace, expected)?
            .filter(|reader| self.source.same_database(&reader.snapshot)))
    }
}

/// A migration-free read for one CLI export. A live WAL is read under
/// SQLite's transaction locks. A quiet immutable read is accepted only
/// while the database and its containing directory stay unchanged.
pub struct ExportReader {
    snapshot: Box<Snapshot>,
    repository: SqliteRepository,
}

impl ExportReader {
    /// A supplied ID may intentionally name a worker, archived chat or
    /// another workspace. The CLI checks the tighter recording policy.
    pub fn by_id(
        path: &Path,
        id: uuid::Uuid,
    ) -> Result<Option<(Self, SessionRecord)>, StorageError> {
        Self::select(path, |db| super::select_session(db, id))
    }

    /// Export an explicit launch name in the active project. A profile
    /// predating launch names is a miss, never a reason to migrate it.
    pub fn by_name(
        path: &Path,
        name: &super::SessionName,
        workspace: &str,
    ) -> Result<Option<(Self, SessionRecord)>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        Self::select(path, |db| {
            if !db.table_exists(None, "session_names")? {
                return Ok(None);
            }
            match name.lookup(db, workspace) {
                Err(StorageError::SessionNameUnavailable) => Ok(None),
                result => result,
            }
        })
    }

    fn select(
        path: &Path,
        lookup: impl FnOnce(&Connection) -> Result<Option<SessionRecord>, StorageError>,
    ) -> Result<Option<(Self, SessionRecord)>, StorageError> {
        let Some((snapshot, db)) = verified_reader(path)? else {
            return Ok(None);
        };
        let session = lookup(&db)?;
        snapshot.verify(&db)?;
        Ok(session.map(|session| {
            (
                Self {
                    snapshot: Box::new(snapshot),
                    repository: SqliteRepository {
                        connection: Arc::new(Mutex::new(db)),
                        approval_authority: None,
                        admission_id: None,
                    },
                },
                session,
            )
        }))
    }

    /// Recheck a picker or implicit selection, including its archive state.
    fn reviewed(
        path: &Path,
        workspace: &str,
        expected: &SessionRecord,
    ) -> Result<Option<Self>, StorageError> {
        if workspace.trim().is_empty()
            || expected.workspace_path != workspace
            || expected.parent_id.is_some()
        {
            return Ok(None);
        }
        let Some((reader, session)) = Self::by_id(path, expected.id)? else {
            return Ok(None);
        };
        if &session != expected
            || reader
                .repository
                .unarchived_session_owners(&[expected.id], false)?
                .is_empty()
        {
            return Ok(None);
        }
        reader.verify()?;
        Ok(Some(reader))
    }

    fn verify(&self) -> Result<(), StorageError> {
        let db = self.repository.lock()?;
        self.snapshot
            .verify(&db)
            .map_err(|_| super::invalid_history())
    }

    /// Finish materializing the export and check that its source survived
    /// the entire read. Release the reader before sending bytes to a sink.
    pub fn materialize<T, E: From<StorageError>>(
        self,
        load: impl FnOnce(&SqliteRepository) -> Result<T, E>,
    ) -> Result<T, E> {
        self.verify()?;
        let payload = load(&self.repository)?;
        self.verify()?;
        Ok(payload)
    }
}

impl SqliteRepository {
    fn export_snapshot(path: &Path) -> Result<Option<Self>, StorageError> {
        let db = if super::history_profile::name(path)?.is_some() {
            let Some((_, db)) = verified_reader(path)? else {
                return Ok(None);
            };
            db
        } else {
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
            db
        };
        Ok(Some(Self {
            connection: Arc::new(Mutex::new(db)),
            approval_authority: None,
            admission_id: None,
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
        Ok(ExportCandidates::read(path, workspace)?
            .map(|list| list.rows)
            .unwrap_or_default())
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
    fn export_selection_rejects_an_identical_database_copy_but_accepts_a_new_wal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history.db");
        let db = SqliteRepository::open(&path).unwrap();
        let row = create(&db, "original");
        drop(db);
        let choices = ExportCandidates::read(&path, "here").unwrap().unwrap();
        let writer = SqliteRepository::open(&path).unwrap();
        create(&writer, "unrelated");
        assert!(choices.reviewed(&path, "here", &row).unwrap().is_some());
        drop(writer);
        let saved = root.path().join("previous.db");
        fs::rename(&path, &saved).unwrap();
        fs::copy(&saved, &path).unwrap();
        assert!(choices.reviewed(&path, "here", &row).unwrap().is_none());
        let fresh = ExportCandidates::read(&path, "here").unwrap().unwrap();
        assert!(fresh.reviewed(&path, "here", &row).unwrap().is_some());
    }

    #[test]
    fn export_reader_holds_one_committed_view_and_rechecks_archive_and_ownership() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("session#%2f.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let row = create(&repo, "before");
        let reader = ExportReader::reviewed(&path, "here", &row)
            .unwrap()
            .unwrap();
        let after = repo.update_session_title(row.id, "after").unwrap();
        assert_eq!(
            reader.materialize(|db| db.get_session(row.id)).unwrap(),
            Some(row.clone())
        );
        assert!(ExportReader::reviewed(&path, "here", &row)
            .unwrap()
            .is_none());
        assert!(ExportReader::reviewed(&path, "elsewhere", &after)
            .unwrap()
            .is_none());
        repo.set_session_archived(row.id, true).unwrap();
        assert!(ExportReader::reviewed(&path, "here", &after)
            .unwrap()
            .is_none());
        let (explicit, current) = ExportReader::by_id(&path, row.id).unwrap().unwrap();
        assert_eq!(current, after);
        assert_eq!(
            explicit.materialize(|db| db.get_session(row.id)).unwrap(),
            Some(after)
        );
    }

    #[test]
    fn named_export_stays_on_the_original_committed_row_and_never_creates_a_profile() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("session#%2f.db");
        let name = "ses_named".parse().unwrap();
        let read = || ExportReader::by_name(&path, &name, "here");
        assert!(read().unwrap().is_none());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
        let repo = SqliteRepository::open(&path).unwrap();
        let row = repo
            .create_named_session(
                &NewSession::new("here", "model").with_title("original"),
                None,
                &name,
            )
            .unwrap();
        repo.set_session_archived(row.id, true).unwrap();
        let other = create(&repo, "newer");
        assert!(ExportReader::by_name(&path, &name, "elsewhere")
            .unwrap()
            .is_none());
        let (reader, before) = read().unwrap().unwrap();
        assert_eq!(before, row);
        repo.lock()
            .unwrap()
            .execute(
                "UPDATE session_names SET session_id=?1",
                [other.id.to_string()],
            )
            .unwrap();
        assert_eq!(
            reader.materialize(|db| db.get_session(before.id)).unwrap(),
            Some(row)
        );
        assert_eq!(read().unwrap().unwrap().1, other);
        drop(repo);
        let bytes = fs::read(&path).unwrap();
        let (reader, selected) = read().unwrap().unwrap();
        assert_eq!(selected, other);
        assert_eq!(
            reader
                .materialize(|db| db.get_session(selected.id))
                .unwrap(),
            Some(other)
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn named_export_never_adds_a_name_table_to_a_legacy_store() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("legacy.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let row = create(&repo, "ses_missing");
        repo.lock()
            .unwrap()
            .execute("DROP TABLE session_names", [])
            .unwrap();
        drop(repo);
        let bytes = fs::read(&path).unwrap();
        assert!(
            ExportReader::by_name(&path, &"ses_missing".parse().unwrap(), "here")
                .unwrap()
                .is_none()
        );
        assert_eq!(ExportReader::by_id(&path, row.id).unwrap().unwrap().1, row);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn export_reader_discards_a_quiet_result_if_a_writer_opens_during_loading() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("closed.db");
        let db = SqliteRepository::open(&path).unwrap();
        let row = create(&db, "title");
        drop(db);
        let (reader, _) = ExportReader::by_id(&path, row.id).unwrap().unwrap();
        let mut live = None;
        let result = reader.materialize(|repo| {
            let prior = repo.get_session(row.id)?;
            let writer = SqliteRepository::open(&path)?;
            writer.update_session_title(row.id, "updated")?;
            live = Some(writer);
            Ok::<_, StorageError>(prior)
        });
        assert!(result.is_err());
        assert_eq!(
            live.unwrap().get_session(row.id).unwrap().unwrap().title,
            "updated"
        );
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
