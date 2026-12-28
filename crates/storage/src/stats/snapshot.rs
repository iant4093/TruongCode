//! A short-lived report must not initialize a database or a missing WAL
//! index. A live WAL still needs SQLite's normal read locks and snapshot.
//! Use metadata only on Unix. Closing another descriptor on the same inode
//! could discard advisory locks held by a repository in this process.
use crate::repository::{
    approvals::readonly::{entry, parent_id, quiet_uri},
    StorageError,
};
use rusqlite::{Connection, OpenFlags};
use std::{
    io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[cfg(test)]
mod tests;

type Id = (u64, u64);

#[derive(PartialEq, Eq)]
enum Mode {
    // SQLite ignores locks and changes with immutable=1. Only use it for a
    // single read of a quiet file and discard the result on any observed
    // change. Reopening a stable file must not create a new WAL or SHM.
    Quiet {
        size: u64,
        modified: SystemTime,
        #[cfg(unix)]
        changed: (i64, i64),
    },
    // WAL and SHM contents may legitimately change throughout a transaction.
    // Verify continued ownership while SQLite handles that coordination.
    Wal {
        log: Id,
        index: Id,
    },
}

#[derive(PartialEq, Eq)]
pub(crate) struct Snapshot {
    path: PathBuf,
    directory: Id,
    database: Id,
    mode: Mode,
}

fn unavailable() -> StorageError {
    io::Error::other("The usage database changed or its SQLite files are incomplete. Retry after the database settles.").into()
}

fn local_path(path: &Path) -> Result<PathBuf, StorageError> {
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(unavailable());
    }
    #[cfg(windows)]
    if path.components().any(|part| {
        matches!(part,Component::Normal(name)
        if name.to_str().is_none_or(|s|s.contains(':')||s.ends_with(['.', ' '])))
    }) {
        return Err(unavailable());
    }
    let path = std::path::absolute(path)?;
    #[cfg(windows)]
    if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(
        p.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(unavailable());
    }
    // Temp directories on macOS commonly use these system aliases.
    #[cfg(target_os = "macos")]
    if path.starts_with("/var") || path.starts_with("/tmp") {
        return Ok(Path::new("/private").join(path.strip_prefix("/").map_err(|_| unavailable())?));
    }
    Ok(path)
}

impl Snapshot {
    /// Pin the identities of a live database and its sidecars without
    /// opening additional descriptors or treating a checkpoint as a change.
    pub(crate) fn live(path: &Path) -> Result<Self, StorageError> {
        Self::inspect(&local_path(path)?)?
            .filter(|snapshot| matches!(snapshot.mode, Mode::Wal { .. }))
            .ok_or_else(unavailable)
    }

    pub(crate) fn database_id(&self) -> Id {
        self.database
    }

    /// Two independent reads can span journal creation or a checkpoint.
    /// Only the owner of the main database must match across those reads.
    pub(crate) fn same_database(&self, other: &Self) -> bool {
        self.path == other.path
            && self.directory == other.directory
            && self.database == other.database
    }

    fn inspect(path: &Path) -> Result<Option<Self>, StorageError> {
        let parent = path.parent().ok_or_else(unavailable)?;
        let Some(directory) = parent_id(parent).map_err(|_| unavailable())? else {
            return Ok(None);
        };
        let file = |suffix: &str| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            entry(Path::new(&name), false).map_err(|_| unavailable())
        };
        if file("-journal")?.is_some() {
            return Err(unavailable());
        }
        let db = file("")?;
        let wal = file("-wal")?;
        let shm = file("-shm")?;
        let Some((database, metadata)) = db else {
            return if wal.is_none() && shm.is_none() {
                Ok(None)
            } else {
                Err(unavailable())
            };
        };
        let mode = match (wal, shm) {
            (None, None) => {
                #[cfg(unix)]
                use std::os::unix::fs::MetadataExt;
                Mode::Quiet {
                    size: metadata.len(),
                    modified: metadata.modified()?,
                    #[cfg(unix)]
                    changed: (metadata.ctime(), metadata.ctime_nsec()),
                }
            }
            // TRUNCATE checkpoints can leave a zero-length WAL beside a
            // working index. A nonempty WAL needs at least its 32-byte
            // header. SQLite maps the index in units of 32 KiB.
            (Some((log, w)), Some((index, s)))
                if (w.len() == 0 || w.len() >= 32) && s.len() >= 32768 && s.len() % 32768 == 0 =>
            {
                Mode::Wal { log, index }
            }
            _ => return Err(unavailable()),
        };
        Ok(Some(Self {
            path: path.to_owned(),
            directory,
            database,
            mode,
        }))
    }

    pub(crate) fn open(path: &Path) -> Result<Option<(Self, Connection)>, StorageError> {
        let Some(snapshot) = Self::inspect(&local_path(path)?)? else {
            return Ok(None);
        };
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let db = match snapshot.mode {
            Mode::Wal { .. } => Connection::open_with_flags(&snapshot.path, flags)?,
            Mode::Quiet { .. } => Connection::open_with_flags(
                quiet_uri(&snapshot.path).map_err(|_| unavailable())?,
                flags | OpenFlags::SQLITE_OPEN_URI,
            )?,
        };
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
        crate::repository::history_profile::verify(&snapshot.path, &db)?;
        Ok(Some((snapshot, db)))
    }

    pub(crate) fn verify(&self, db: &Connection) -> Result<(), StorageError> {
        if Self::inspect(&self.path)?.as_ref() != Some(self) {
            return Err(unavailable());
        }
        if matches!(self.mode, Mode::Wal { .. }) {
            let mode: String = db.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
            if !mode.eq_ignore_ascii_case("wal") {
                return Err(unavailable());
            }
        }
        Ok(())
    }
}
