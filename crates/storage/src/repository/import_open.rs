//! Writable native history for an operation that may start a fresh profile.
//! Existing files always pass the same checks as a session lookup.

use super::{
    apply_migrations,
    approvals::readonly::{entry, parent_id},
    existing_database_path, invalid_history, SqliteRepository, StorageError,
};
use rusqlite::{Connection, OpenFlags};
use std::{fs, io, path::Path};
use tempfile::TempPath;

impl SqliteRepository {
    /// Admit existing native history or initialize a missing local profile.
    /// Unrecognized databases and detached SQLite sidecars are never adopted.
    pub fn open_history(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = existing_database_path(path.as_ref())?;
        if let Some(repository) = Self::open_existing(&path)? {
            return Ok(repository);
        }
        let parent = path.parent().ok_or_else(invalid_history)?;
        let profile = super::history_profile::name(&path)?;
        // Only new stores need the publication lease. Independent
        // publishers can proceed together, but not during final removal.
        let _publication = super::history_guard::publish(&path)?;
        if profile.is_some() {
            super::history_profile::prepare_directory(parent)?;
        } else if parent_id(parent)?.is_none() {
            fs::create_dir_all(parent)?;
        }
        FreshHistory::prepare(parent, profile)?.publish(&path)
    }
}

// Only a closed, empty, migrated database is ever published. In particular
// there is no check-then-open(CREATE) window on the final history filename.
struct FreshHistory {
    path: TempPath,
    file: (u64, u64),
    closed: Option<(u64, std::time::SystemTime)>,
    directory: (u64, u64),
    #[cfg(unix)]
    _parent: fs::File,
    #[cfg(windows)]
    _parents: Vec<fs::File>,
}

impl FreshHistory {
    fn prepare(parent: &Path, profile: Option<&str>) -> Result<Self, StorageError> {
        let directory = parent_id(parent)?.ok_or_else(invalid_history)?;
        #[cfg(unix)]
        let pin = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(parent)?
        };
        #[cfg(windows)]
        let pins = {
            let canonical = parent.canonicalize()?;
            let root = canonical.ancestors().last().ok_or_else(invalid_history)?;
            let relative = canonical
                .strip_prefix(root)
                .map_err(|_| invalid_history())?;
            crate::guarded_file::pin_local_parent(root, &relative.join("history.db"))
                .ok_or_else(invalid_history)?
        };
        if parent_id(parent)? != Some(directory) {
            return Err(invalid_history());
        }
        // Close the ordinary descriptor before SQLite opens the file. In
        // particular, never close a second descriptor on a live Unix DB.
        let path = tempfile::Builder::new()
            .prefix("history-")
            .suffix(".db")
            .tempfile_in(parent)?
            .into_temp_path();
        let (file, _) = entry(&path, false)?.ok_or_else(invalid_history)?;
        let mut fresh = Self {
            path,
            file,
            closed: None,
            directory,
            #[cfg(unix)]
            _parent: pin,
            #[cfg(windows)]
            _parents: pins,
        };
        fresh.verify(true)?;
        let mut connection = Connection::open_with_flags(
            &fresh.path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        fresh.verify(true)?;
        // Leave WAL setup and runtime tables to the ordinary native open.
        let migrated = apply_migrations(&mut connection).and_then(|()| match profile {
            Some(name) => super::history_profile::initialize(&mut connection, name),
            None => Ok(()),
        });
        connection.close().map_err(|(_, error)| error)?;
        fresh.verify(false)?;
        migrated?;
        Ok(fresh)
    }

    fn verify(&mut self, empty: bool) -> Result<(), StorageError> {
        // If another file or directory took its place, the old name no
        // longer identifies a temporary file we can safely remove.
        self.path.disable_cleanup(true);
        let parent = self.path.parent().ok_or_else(invalid_history)?;
        if parent_id(parent)? != Some(self.directory) {
            return Err(invalid_history());
        }
        let (id, metadata) = entry(&self.path, false)?.ok_or_else(invalid_history)?;
        if id != self.file || empty && metadata.len() != 0 {
            return Err(invalid_history());
        }
        if !empty {
            // Record the first post-close metadata. A changed file can
            // retain its identity when another writer truncates it in place.
            let stamp = (metadata.len(), metadata.modified()?);
            if *self.closed.get_or_insert(stamp) != stamp {
                return Err(invalid_history());
            }
        }
        self.path.disable_cleanup(false);
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut name = self.path.as_os_str().to_owned();
            name.push(suffix);
            if entry(Path::new(&name), false)?.is_some() {
                return Err(invalid_history());
            }
        }
        Ok(())
    }

    fn publish(mut self, destination: &Path) -> Result<SqliteRepository, StorageError> {
        let parent = destination.parent().ok_or_else(invalid_history)?;
        self.verify(false)?;
        if self.path.parent() != Some(parent) {
            return Err(invalid_history());
        }
        // Check for detached sidecars again after preparing the schema. A
        // concurrent creator can win, but only native history may be used.
        let existing = SqliteRepository::open_existing(destination);
        self.verify(false)?;
        if let Some(repository) = existing? {
            return Ok(repository);
        }
        let installed = match self.path.persist_noclobber(destination) {
            Ok(()) => true,
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => false,
            Err(error) => return Err(error.error.into()),
        };
        let verify = || -> Result<(), StorageError> {
            if parent_id(parent)? != Some(self.directory)
                || installed && entry(destination, false)?.map(|(id, _)| id) != Some(self.file)
            {
                return Err(invalid_history());
            }
            Ok(())
        };
        verify()?;
        let repo = SqliteRepository::open_existing(destination)?.ok_or_else(invalid_history)?;
        verify()?;
        Ok(repo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    #[test]
    fn fresh_history_admits_a_native_winner_and_retires_its_closed_staging_file() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().canonicalize().unwrap().join("Profile #50%");
        fs::create_dir(&parent).unwrap();
        let path = parent.join("chat.db");
        let pending = FreshHistory::prepare(&parent, None).unwrap();
        let staged = pending.path.to_path_buf();
        let name = staged.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("history-") && name.ends_with(".db"));
        assert!(name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.'));
        assert!(!path.exists());

        let first = SqliteRepository::open_history(&path).unwrap();
        let row = first
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        let other = pending.publish(&path).unwrap();
        assert_eq!(other.list_sessions().unwrap(), [row]);
        assert!(!staged.exists());
        drop((first, other));
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    }

    #[test]
    fn history_publication_rechecks_unknown_files_and_new_sidecars() {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let temp = tempfile::tempdir().unwrap();
            let parent = temp.path().canonicalize().unwrap();
            let path = parent.join("chat.db");
            let pending = FreshHistory::prepare(&parent, None).unwrap();
            let raced = parent.join(format!("chat.db{suffix}"));
            if suffix.is_empty() {
                let other = Connection::open(&raced).unwrap();
                other
                    .execute_batch("CREATE TABLE private(value TEXT);")
                    .unwrap();
            } else {
                fs::write(&raced, b"untouched").unwrap();
            }
            let before = fs::read(&raced).unwrap();
            assert!(pending.publish(&path).is_err());
            assert_eq!(path.exists(), suffix.is_empty());
            assert_eq!(fs::read(raced).unwrap(), before);
            assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
        }
    }

    #[test]
    fn history_publication_does_not_install_or_remove_a_replacement_file() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().canonicalize().unwrap();
        let path = parent.join("chat.db");
        let pending = FreshHistory::prepare(&parent, None).unwrap();
        let staged = pending.path.to_path_buf();
        fs::rename(&staged, parent.join("moved.db")).unwrap();
        fs::write(&staged, b"other data").unwrap();
        assert!(pending.publish(&path).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read(staged).unwrap(), b"other data");
    }

    #[test]
    fn history_publication_refuses_an_in_place_change_after_sqlite_closes() {
        use std::time::{Duration, SystemTime};
        for truncate in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let parent = temp.path().canonicalize().unwrap();
            let path = parent.join("chat.db");
            let pending = FreshHistory::prepare(&parent, None).unwrap();
            let staged = pending.path.to_path_buf();
            if truncate {
                fs::write(&staged, b"changed").unwrap();
            } else {
                let when = SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800);
                fs::File::options()
                    .write(true)
                    .open(&staged)
                    .unwrap()
                    .set_modified(when)
                    .unwrap();
            }
            let changed = fs::read(&staged).unwrap();
            assert!(pending.publish(&path).is_err());
            assert!(!path.exists());
            assert_eq!(fs::read(staged).unwrap(), changed);
        }
    }

    #[cfg(unix)]
    #[test]
    fn history_publication_rejects_a_replaced_parent_even_when_the_name_is_reused() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let parent = root.join("profile");
        fs::create_dir(&parent).unwrap();
        let pending = FreshHistory::prepare(&parent, None).unwrap();
        let staged = pending.path.to_path_buf();
        fs::rename(&parent, root.join("moved")).unwrap();
        fs::create_dir(&parent).unwrap();
        fs::write(&staged, b"other data").unwrap();
        assert!(pending.publish(&parent.join("chat.db")).is_err());
        assert_eq!(fs::read(staged).unwrap(), b"other data");
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
    }
}
