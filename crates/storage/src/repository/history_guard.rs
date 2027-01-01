//! Discover managed chat stores and coordinate new publication with worktree
//! removal. No repository migration or profile initialization during discovery.
use super::{
    approvals::readonly::{entry, parent_id},
    existing_database_path, history_profile, invalid_history, validate_native_schema,
    SqliteRepository, StorageError,
};
use crate::stats::snapshot::Snapshot;
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
    time::Duration,
};

type Id = (u64, u64);
const DEFAULT: &str = "opencode.db";
// A live WAL can use three descriptors. Keep 32 profiles plus the
// default below 100, leaving space for the active runtime and Git.
const MAX_NAMED: usize = 32;

pub(super) fn data_root(path: &Path) -> Result<Option<&Path>, StorageError> {
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    if history_profile::name(path)?.is_some() {
        let data = parent.parent().ok_or_else(invalid_history)?;
        if parent.file_name().is_none_or(|s| s != "history")
            || data.file_name().is_none_or(|s| s != "opencode-rs")
        {
            return Err(invalid_history());
        }
        return Ok(Some(data));
    }
    if parent.file_name().is_some_and(|name| name == "opencode-rs")
        && path.file_name().is_some_and(|name| name == DEFAULT)
    {
        Ok(Some(parent))
    } else {
        Ok(None)
    }
}

/// Publishers may share a lease. The final removal asks for exclusive
/// access and never waits behind a concurrent publisher or remover.
pub(crate) struct Lease {
    _handle: File,
    #[cfg(windows)]
    _parents: Vec<File>,
}

// flock is tied to the open file description. A concurrent child can
// briefly hold a duplicate between fork and exec, even for a close-on-exec
// descriptor. End our own lease on drop rather than waiting for the last
// duplicate to close. Each publisher opens its own description.
#[cfg(unix)]
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self._handle.unlock();
    }
}

pub(super) fn publish(path: &Path) -> Result<Option<Lease>, StorageError> {
    let Some(data) = data_root(path)? else {
        return Ok(None);
    };
    if parent_id(data)?.is_none() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(data)?;
    }
    let id = parent_id(data)?.ok_or_else(invalid_history)?;
    acquire(data, id, true).map(Some)
}

#[cfg(unix)]
fn acquire(data: &Path, id: Id, publish: bool) -> Result<Lease, StorageError> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(data)?;
    let metadata = dir.metadata()?;
    if (metadata.dev(), metadata.ino()) != id {
        return Err(invalid_history());
    }
    if publish {
        dir.try_lock_shared()
    } else {
        dir.try_lock()
    }
    .map_err(|_| invalid_history())?;
    let lease = Lease { _handle: dir };
    if parent_id(data)? != Some(id) {
        return Err(invalid_history());
    }
    Ok(lease)
}

#[cfg(windows)]
fn acquire(data: &Path, id: Id, publish: bool) -> Result<Lease, StorageError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    // Announce before checking for the other operation. Unique publisher
    // files may coexist. DELETE_ON_CLOSE also releases a crashed process.
    const PUBLISH: &str = ".history-publisher-";
    const REMOVE: &str = ".history-removal";
    let name = if publish {
        format!("{PUBLISH}{}", uuid::Uuid::new_v4())
    } else {
        REMOVE.into()
    };
    let canonical = data.canonicalize()?;
    let root = canonical.ancestors().last().ok_or_else(invalid_history)?;
    let relative = canonical
        .strip_prefix(root)
        .map_err(|_| invalid_history())?;
    let pins = crate::guarded_file::pin_local_parent(root, &relative.join(&name))
        .ok_or_else(invalid_history)?;
    if parent_id(data)? != Some(id) {
        return Err(invalid_history());
    }
    let marker = File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(canonical.join(name))?;
    if publish {
        if !matches!(fs::symlink_metadata(canonical.join(REMOVE)), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(invalid_history());
        }
    } else {
        for (i, item) in fs::read_dir(&canonical)?.enumerate() {
            if i >= 4096 || item?.file_name().to_string_lossy().starts_with(PUBLISH) {
                return Err(invalid_history());
            }
        }
    }
    Ok(Lease {
        _handle: marker,
        _parents: pins,
    })
}

pub(crate) struct Histories {
    root: PathBuf,
    id: Id,
    current: PathBuf,
    current_id: Id,
}

impl SqliteRepository {
    pub(crate) fn worktree_histories(&self) -> Result<Option<Histories>, StorageError> {
        let db = self.lock()?;
        let source = db.path().ok_or_else(invalid_history)?;
        if source.is_empty() || data_root(Path::new(source))?.is_none() {
            return Ok(None);
        }
        let current = existing_database_path(Path::new(source))?;
        let root = data_root(&current)?.ok_or_else(invalid_history)?.to_owned();
        if self.approval_source().is_some()
            && !self.history_authority_matches(&current, &root.join(DEFAULT))
        {
            return Err(invalid_history());
        }
        let id = parent_id(&root)?.ok_or_else(invalid_history)?;
        let current_id = entry(&current, false)?.ok_or_else(invalid_history)?.0;
        if self.admission_id != Some(current_id) {
            return Err(invalid_history());
        }
        Ok(Some(Histories {
            root,
            id,
            current,
            current_id,
        }))
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct Catalog {
    directory: Option<Id>,
    // The same physical order as the approval/directory writer reservation.
    pub(crate) files: BTreeMap<Id, PathBuf>,
}

impl Histories {
    pub(crate) fn reserve(&self) -> Result<Lease, StorageError> {
        acquire(&self.root, self.id, false)
    }

    pub(crate) fn catalog(&self) -> Result<Catalog, StorageError> {
        if parent_id(&self.root)? != Some(self.id) {
            return Err(invalid_history());
        }
        let mut files = BTreeMap::new();
        let default = self.root.join(DEFAULT);
        if let Some((id, _)) = entry(&default, false)? {
            files.insert(id, default);
        } else {
            for suffix in ["-wal", "-shm", "-journal"] {
                if entry(&self.root.join(format!("{DEFAULT}{suffix}")), false)?.is_some() {
                    return Err(invalid_history());
                }
            }
        }
        let named = self.root.join("history");
        let directory = parent_id(&named)?;
        if directory.is_some() {
            history_profile::directory(&named)?;
            let mut candidates = BTreeSet::new();
            for (i, item) in fs::read_dir(&named)?.enumerate() {
                if i >= MAX_NAMED * 3 {
                    return Err(invalid_history());
                }
                let name = item?
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid_history())?;
                let base = name
                    .strip_suffix("-wal")
                    .or_else(|| name.strip_suffix("-shm"))
                    .unwrap_or(&name);
                let path = named.join(base);
                history_profile::name(&path)?.ok_or_else(invalid_history)?;
                candidates.insert(path);
                if candidates.len() > MAX_NAMED {
                    return Err(invalid_history());
                }
            }
            for path in candidates {
                let (id, _) = entry(&path, false)?.ok_or_else(invalid_history)?;
                if files.insert(id, path).is_some() {
                    return Err(invalid_history());
                }
            }
        }
        if files.get(&self.current_id) != Some(&self.current)
            || parent_id(&named)? != directory
            || parent_id(&self.root)? != Some(self.id)
        {
            return Err(invalid_history());
        }
        Ok(Catalog { directory, files })
    }
}

/// A status read can use a quiet snapshot. Under the final reservation,
/// SQLite itself can create the WAL pair for a previously closed file.
pub(crate) fn inspect(path: &Path, id: Id) -> Result<(Snapshot, Connection), StorageError> {
    if entry(&path.with_extension("db-wal"), false)?.is_some_and(|(_, file)| file.len() > 0) {
        super::validate_wal_header(path)?;
    }
    let (files, db) = Snapshot::open(path)?.ok_or_else(invalid_history)?;
    if files.database_id() != id {
        return Err(invalid_history());
    }
    db.busy_timeout(Duration::ZERO)?;
    validate_native_schema(&db)?;
    files.verify(&db)?;
    Ok((files, db))
}

pub(crate) fn writer(
    path: &Path,
    expected: &Snapshot,
) -> Result<(Snapshot, Connection), StorageError> {
    let id = expected.database_id();
    let (current, reader) = inspect(path, id)?;
    if &current != expected {
        return Err(invalid_history());
    }
    drop(reader);
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::ZERO)?;
    let was_live = entry(&path.with_extension("db-wal"), false)?.is_some();
    current.verify(&db)?;
    validate_native_schema(&db)?;
    history_profile::verify(path, &db)?;
    let (locked, _) = inspect(path, id)?;
    if !locked.same_database(&current)
        || (locked != current && (was_live || Snapshot::live(path)? != locked))
    {
        return Err(invalid_history());
    }
    Ok((locked, db))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn inherited_descriptors_do_not_extend_a_completed_worktree_lease() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap().join("opencode-rs");
        let default = data.join(DEFAULT);
        let first = publish(&default).unwrap().unwrap();
        let second = publish(&data.join("history/second.db")).unwrap().unwrap();
        let id = parent_id(&data).unwrap().unwrap();
        // Deterministically hold the same open description as a child
        // would during process creation, with no race or sleep.
        let inherited_first = first._handle.try_clone().unwrap();
        let inherited_second = second._handle.try_clone().unwrap();
        drop(first);
        assert!(acquire(&data, id, false).is_err());
        drop(second);
        let removal = acquire(&data, id, false).unwrap();
        let inherited_removal = removal._handle.try_clone().unwrap();
        assert!(publish(&default).is_err());
        drop(removal);
        let next = publish(&default).unwrap().unwrap();
        drop((inherited_first, inherited_second, inherited_removal));
        assert!(acquire(&data, id, false).is_err());
        drop(next);
        assert!(acquire(&data, id, false).is_ok());
        assert_eq!(fs::read_dir(data).unwrap().count(), 0);
    }

    #[test]
    fn worktree_leases_distinguish_publishers_from_removal() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().canonicalize().unwrap().join("opencode-rs");
        let named = data.join("history/example.db");
        let default = data.join(DEFAULT);
        let first = publish(&named).unwrap().unwrap();
        let second = publish(&default).unwrap().unwrap();
        let id = parent_id(&data).unwrap().unwrap();
        assert!(acquire(&data, id, false).is_err());
        drop(first);
        assert!(acquire(&data, id, false).is_err());
        drop(second);
        let exclusive = acquire(&data, id, false).unwrap();
        assert!(publish(&named).is_err());
        assert!(publish(&default).is_err());
        drop(exclusive);
        assert!(publish(&default).unwrap().is_some());
        assert_eq!(fs::read_dir(data).unwrap().count(), 0);
    }
}
