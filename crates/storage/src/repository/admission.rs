//! A peer opening a healthy, closed history briefly creates an empty WAL
//! and builds the first 32 KiB of its index. This happens before SQLite's
//! busy handler is available to us. Wait only at this read-only boundary,
//! never after opening a writable connection or starting configuration.
use super::{
    approvals::readonly::{entry, parent_id},
    history_profile, invalid_history, validate_history, validate_pinned_wal, StorageError,
};
use std::{path::Path, time::Duration};

#[cfg(test)]
mod tests;

type Id = (u64, u64);
type Result<T> = std::result::Result<T, StorageError>;

const SHM_PAGE: u64 = 32 * 1024;
const WAL_HEADER: u64 = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileState {
    id: Id,
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    changed: (i64, i64),
}

#[derive(Default)]
struct Files {
    directory: Option<Id>,
    database: Option<FileState>,
    wal: Option<FileState>,
    shm: Option<FileState>,
    journal: Option<FileState>,
}

fn file_state(path: &Path, suffix: &str) -> Result<Option<FileState>> {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    entry(Path::new(&name), false)
        .map(|row| {
            row.map(|(id, meta)| FileState {
                id,
                len: meta.len(),
                modified: meta.modified().ok(),
                #[cfg(unix)]
                changed: {
                    use std::os::unix::fs::MetadataExt;
                    (meta.ctime(), meta.ctime_nsec())
                },
            })
        })
        .map_err(|_| invalid_history())
}

impl Files {
    fn read(path: &Path) -> Result<Self> {
        let parent = path.parent().ok_or_else(invalid_history)?;
        let directory = parent_id(parent).map_err(|_| invalid_history())?;
        if directory.is_none() {
            return Ok(Self::default());
        }
        let database = file_state(path, "")?;
        let mut wal = file_state(path, "-wal")?;
        let shm = file_state(path, "-shm")?;
        // A peer can create the pair between the two metadata reads.
        // Confirm whether the SHM is actually detached before refusing it.
        if wal.is_none() && shm.is_some() {
            wal = file_state(path, "-wal")?;
        }
        Ok(Self {
            directory,
            database,
            wal,
            shm,
            journal: file_state(path, "-journal")?,
        })
    }

    fn shape(&self) -> [bool; 6] {
        [
            self.directory.is_some(),
            self.database.is_some(),
            self.wal.is_some(),
            self.wal.is_some_and(|f| f.len > 0),
            self.shm.is_some(),
            self.journal.is_some(),
        ]
    }

    fn incomplete(&self, named: bool) -> Result<bool> {
        if self.database.is_none() {
            if self.wal.is_some() || self.shm.is_some() || self.journal.is_some() {
                return Err(invalid_history());
            }
            return Ok(false);
        }
        if self.shm.is_some() && self.wal.is_none() {
            return Err(invalid_history());
        }
        if self.database.is_some_and(|f| f.len < 100)
            || self.journal.is_some() && self.wal.is_some()
            || self
                .shm
                .is_some_and(|f| f.len > SHM_PAGE && f.len % SHM_PAGE != 0)
        {
            return Err(invalid_history());
        }
        // Named snapshots require a live pair. Ordinary history can still
        // let SQLite rebuild a missing index from an intact WAL.
        Ok(self.journal.is_some_and(|f| named || f.len != 0)
            || self.wal.is_some_and(|f| (1..WAL_HEADER).contains(&f.len))
            || self.shm.is_some_and(|f| f.len < SHM_PAGE)
            || named && self.wal.is_some() && self.shm.is_none())
    }
}

// Bind every file at first sight, including files that appear while a
// different one is settling. Never follow an identity swap across a wait.
#[derive(Default)]
struct Owners {
    directory: Option<Id>,
    database: Option<Id>,
    wal: Option<FileState>,
    shm: Option<FileState>,
    journal: Option<Id>,
    changed_while_quiet: bool,
}

fn pin(owner: &mut Option<Id>, current: Option<Id>) -> Result<()> {
    if owner.is_some() && *owner != current {
        return Err(invalid_history());
    }
    *owner = current;
    Ok(())
}

fn pin_sidecar(owner: &mut Option<FileState>, current: Option<FileState>) -> Result<()> {
    if let Some(old) = owner {
        if current.is_none_or(|file| file.id != old.id || file.len < old.len) {
            return Err(invalid_history());
        }
    }
    *owner = current;
    Ok(())
}

impl Owners {
    fn observe(&mut self, files: &Files) -> Result<()> {
        pin(&mut self.directory, files.directory)?;
        pin(&mut self.database, files.database.map(|f| f.id))?;
        pin_sidecar(&mut self.wal, files.wal)?;
        pin_sidecar(&mut self.shm, files.shm)?;
        if let Some(journal) = files.journal {
            pin(&mut self.journal, Some(journal.id))?;
        }
        Ok(())
    }

    fn settling(&self, files: &Files, named: bool) -> Result<bool> {
        // The first switch from rollback mode to WAL briefly has a live
        // journal. Never open it for recovery. After its removal require
        // the complete replacement WAL pair on the original database.
        Ok(files.incomplete(named)?
            || (self.changed_while_quiet || self.journal.is_some() && files.journal.is_none())
                && (files.wal.is_none() || files.shm.is_none()))
    }
}

pub(super) struct Admission {
    directory: Id,
    pub(super) database: Id,
    wal: Option<Id>,
    shm: Option<Id>,
    journal: Option<Id>,
}

impl Admission {
    pub(super) fn verify(&self, path: &Path) -> Result<()> {
        let files = Files::read(path)?;
        if files.directory != Some(self.directory)
            || files.database.map(|f| f.id) != Some(self.database)
            || self.wal.is_some() && files.wal.map(|f| f.id) != self.wal
            || self.shm.is_some() && files.shm.map(|f| f.id) != self.shm
            || self.journal.is_some() && files.journal.is_some_and(|f| Some(f.id) != self.journal)
        {
            return Err(invalid_history());
        }
        Ok(())
    }
}

pub(super) fn check(path: &Path, expected: Option<Id>) -> Result<Option<Admission>> {
    settle(path, expected, Files::read(path)?, std::thread::sleep)
}

fn settle(
    path: &Path,
    expected: Option<Id>,
    mut files: Files,
    mut pause: impl FnMut(Duration),
) -> Result<Option<Admission>> {
    let named = history_profile::name(path)?.is_some();
    let mut owners = Owners {
        database: expected,
        ..Default::default()
    };
    for millis in [1, 2, 4, 8, 16, 32, 0] {
        owners.observe(&files)?;
        if !owners.settling(&files, named)? {
            let admission = match (files.directory, files.database) {
                (Some(directory), Some(main)) => {
                    if let Some(wal) = files.wal.filter(|f| f.len > 0) {
                        validate_pinned_wal(path, directory, wal.id, wal.len, || {})?;
                    }
                    let admission = Admission {
                        directory,
                        database: main.id,
                        wal: owners.wal.map(|f| f.id),
                        shm: owners.shm.map(|f| f.id),
                        journal: owners.journal,
                    };
                    admission.verify(path)?;
                    Some(admission)
                }
                (_, None) => None,
                _ => return Err(invalid_history()),
            };
            // The comparison below distinguishes a named snapshot that
            // crossed a quiet-to-WAL transition from a stable invalid store.
            let checked = if named && admission.is_some() {
                check_profile(path)
            } else {
                Ok(())
            };
            let current = Files::read(path)?;
            owners.observe(&current)?;
            // The rollback journal can appear and vanish entirely within
            // the read-only snapshot. In the gap before WAL creation the
            // same named file looks quiet again, but its stamp has changed.
            // Require a complete WAL pair before trusting another snapshot.
            if named
                && files.database.is_some()
                && files.wal.is_none()
                && current.wal.is_none()
                && files.database != current.database
            {
                owners.changed_while_quiet = true;
            }
            if current.shape() == files.shape() && !owners.settling(&current, named)? {
                checked?;
                return Ok(admission);
            }
        }
        if millis == 0 {
            break;
        }
        pause(Duration::from_millis(millis));
        files = Files::read(path)?;
    }
    Err(invalid_history())
}

fn check_profile(path: &Path) -> Result<()> {
    let (snapshot, reader) =
        crate::stats::snapshot::Snapshot::open(path)?.ok_or_else(invalid_history)?;
    validate_history(&reader)?;
    snapshot.verify(&reader)
}
