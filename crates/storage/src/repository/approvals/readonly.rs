//! A temporary chat owns no persistent repository, but project permissions
//! still belong to the real workspace. Never migrate, create, or publish a
//! writable handle to the approvals database.

use super::super::{
    read_user_version, ApprovalRecord, PermissionAction, PermissionEffect, SqliteRepository,
    StorageError, BUSY_TIMEOUT, LATEST_SCHEMA_VERSION,
};
use rusqlite::{Connection, OpenFlags};
use std::{
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(test)]
mod tests;

/// Existing permissions for exactly one normalized workspace. Keep handles
/// to both the original file and its directory so their IDs cannot be reused.
pub struct ReadOnlyApprovals {
    path: PathBuf,
    workspace: String,
    owner: Option<(File, File)>,
}

fn unavailable() -> StorageError {
    io::Error::other("Could not verify saved project approvals.").into()
}

impl ReadOnlyApprovals {
    /// Pin an absolute local database path and load only the ordered settings
    /// for this workspace. A genuinely missing database starts with no rules.
    pub fn open(path: &Path, workspace: &str) -> Result<(Self, Vec<ApprovalRecord>), StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        Self::load(path, workspace).map_err(|_| unavailable())
    }

    fn load(path: &Path, workspace: &str) -> Result<(Self, Vec<ApprovalRecord>), StorageError> {
        let source = Self::source(path, workspace)?;
        let rows = source.read(|repo| {
            // Check only this table, including the indexes used to match
            // grants. An invalid index must not hide a saved denial.
            let check: String = repo.lock()?.query_row(
                "PRAGMA integrity_check('permission_approvals')",
                [],
                |row| row.get(0),
            )?;
            if check != "ok" {
                return Err(unavailable());
            }
            repo.list_approvals(workspace)
        })?;
        Ok((source, rows))
    }

    fn source(path: &Path, workspace: &str) -> Result<Self, StorageError> {
        if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(unavailable());
        }
        // The ordinary system temp directories on macOS use these aliases.
        #[cfg(target_os = "macos")]
        let normalized = if path.starts_with("/var") || path.starts_with("/tmp") {
            Some(Path::new("/private").join(path.strip_prefix("/").map_err(|_| unavailable())?))
        } else {
            None
        };
        #[cfg(target_os = "macos")]
        let path = normalized.as_deref().unwrap_or(path);
        #[cfg(windows)]
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(
            p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
            || path.components().any(|part| {
                matches!(part, Component::Normal(name)
                if name.to_str().is_none_or(|s| s.contains(':') || s.ends_with(['.', ' '])))
            })
        {
            return Err(unavailable());
        }
        Ok(Self {
            path: path.to_owned(),
            workspace: workspace.to_owned(),
            owner: pin(path)?,
        })
    }

    /// Check a proposed global replacement across all local workspaces.
    /// No workspace, rule, or database diagnostic crosses this boundary.
    pub fn has_mcp_allow(path: &Path, name: &str) -> Result<bool, StorageError> {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(unavailable());
        }
        Self::source(path, "")
            .and_then(|source| {
                source.read(|repo| {
                    let db = repo.lock()?;
                    scan_mcp(&db, name)
                })
            })
            .map_err(|_| unavailable())
    }

    /// A literal mismatch before the first glob operator proves a grant
    /// cannot apply. Any uncertainty requires choosing a new server name.
    pub fn mcp_allow_overlaps(name: &str, action: PermissionAction, pattern: &str) -> bool {
        let prefix = pattern
            .split(['*', '?', '[', '{', '\\'])
            .next()
            .unwrap_or_default();
        let possible = |target: &str, more: bool| {
            pattern == target
                || (more && prefix.starts_with(target))
                || (prefix != pattern && target.starts_with(prefix))
        };
        match action {
            PermissionAction::Mcp => {
                possible(&format!("{name}_"), true)
                    || possible(&format!("mcp header retry: {name}_"), true)
                    || possible(&format!("mcp events: {name}"), false)
                    || ["poll", "subscribe", "unsubscribe"]
                        .iter()
                        .any(|kind| possible(&format!("mcp {kind}: {name}:"), true))
            }
            PermissionAction::Read => {
                possible(&format!("mcp resources: {name}"), false)
                    || possible(&format!("mcp resource: {name}:"), true)
            }
            _ => false,
        }
    }

    /// Look up the exact escaped pattern just before a saved allow is used.
    /// A failed check is distinct from a deliberately revoked (absent) rule.
    pub fn effect(
        &self,
        action: PermissionAction,
        pattern: &str,
    ) -> Result<Option<PermissionEffect>, StorageError> {
        self.read(|repo| repo.approval_effect(&self.workspace, action, pattern))
            .map_err(|_| unavailable())
    }

    fn read<T: Default>(
        &self,
        query: impl FnOnce(&SqliteRepository) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let before = self.inspect()?;
        if self.owner.is_none() {
            return Ok(T::default());
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        // SQLite's read-only mode can create -wal and -shm on a closed
        // database. Only suppress locking for one stable, sidecar-free read.
        // Never ignore an existing WAL or retain an old snapshot between calls.
        let db = if before.wal.is_some() {
            Connection::open_with_flags(&self.path, flags)?
        } else {
            Connection::open_with_flags(quiet_uri(&self.path)?, flags | OpenFlags::SQLITE_OPEN_URI)?
        };
        db.busy_timeout(BUSY_TIMEOUT)?;
        db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; BEGIN DEFERRED")?;
        if read_user_version(&db)? != LATEST_SCHEMA_VERSION {
            return Err(unavailable());
        }
        let repo = SqliteRepository {
            connection: Arc::new(Mutex::new(db)),
            approval_authority: None,
            admission_id: None,
        };
        let result = query(&repo)?;
        if before != self.inspect()? {
            return Err(unavailable());
        }
        Ok(result)
    }

    fn inspect(&self) -> Result<State, StorageError> {
        let parent = self.path.parent().ok_or_else(unavailable)?;
        let directory = parent_id(parent)?;
        let sidecar = |suffix: &str| {
            let mut name = self.path.as_os_str().to_owned();
            name.push(suffix);
            entry(Path::new(&name), false)
        };
        if sidecar("-journal")?.is_some() {
            return Err(unavailable());
        }
        let wal = sidecar("-wal")?;
        let shm = sidecar("-shm")?;
        let wal = match (wal, shm) {
            (None, None) => None,
            (Some(log), Some(index)) if self.owner.is_some() => Some((log.0, index.0)),
            _ => return Err(unavailable()),
        };
        let db = match (&self.owner, entry(&self.path, false)?) {
            (None, None) => None,
            (Some((dir, file)), Some((current, meta)))
                if Some(id(dir)?) == directory && id(file)? == current =>
            {
                Some((meta.len(), meta.modified()?))
            }
            _ => return Err(unavailable()),
        };
        Ok(State { db, wal })
    }
}

/// A full table walk avoids trusting a possibly incomplete secondary index.
/// Bound both the walk and the text processed. Never enumerate projects.
fn scan_mcp(db: &Connection, name: &str) -> Result<bool, StorageError> {
    const MAX_ROWS: u32 = 16_384;
    let version = || db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0));
    let before = version()?;
    let mut statement = db.prepare(
        "SELECT action, pattern, effect, id,
                typeof(workspace_path) = 'text' AND length(CAST(workspace_path AS BLOB)) BETWEEN 1 AND 32768
                AND typeof(created_at) = 'integer'
         FROM permission_approvals NOT INDEXED LIMIT ?1",
    )?;
    let mut rows = statement.query([MAX_ROWS + 1])?;
    let mut total = 0;
    let mut remaining = MAX_ROWS;
    while let Some(row) = rows.next()? {
        remaining = remaining.checked_sub(1).ok_or_else(unavailable)?;
        let field = |index| row.get_ref(index)?.as_str().map_err(|_| unavailable());
        let action = PermissionAction::from_key(field(0)?).ok_or_else(unavailable)?;
        let pattern = field(1)?;
        let effect = field(2)?;
        total += pattern.len();
        if pattern.is_empty()
            || pattern.len() > 8192
            || total > 8 * 1024 * 1024
            || !matches!(effect, "allow" | "ask" | "deny")
            || uuid::Uuid::parse_str(field(3)?).is_err()
            || !row.get::<_, bool>(4)?
        {
            return Err(unavailable());
        }
        if matches!(action, PermissionAction::Read | PermissionAction::Mcp)
            && pattern.contains(['*', '?', '[', '{', '\\'])
            && opencode_core::permission::engine::validate_permission_glob(pattern).is_err()
        {
            return Err(unavailable());
        }
        if effect == "allow" && ReadOnlyApprovals::mcp_allow_overlaps(name, action, pattern) {
            return Ok(true);
        }
    }
    // Only check indexes after bounding the table scan.
    let check: String = db.query_row(
        "PRAGMA integrity_check('permission_approvals')",
        [],
        |row| row.get(0),
    )?;
    if check != "ok" {
        return Err(unavailable());
    }
    db.execute_batch("COMMIT")?;
    if version()? != before {
        return Err(unavailable());
    }
    Ok(false)
}

type Id = (u64, u64);

#[derive(PartialEq, Eq)]
struct State {
    db: Option<(u64, std::time::SystemTime)>,
    wal: Option<(Id, Id)>,
}

pub(crate) fn quiet_uri(path: &Path) -> Result<String, StorageError> {
    let raw = path.to_str().ok_or_else(unavailable)?;
    #[cfg(windows)]
    let raw = format!(
        "/{}",
        raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/")
    );
    // SQLite decodes percent escapes in the filename. Quote user characters
    // before adding our options so the path cannot supply URI parameters.
    let name = raw
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    Ok(format!("file:{name}?mode=ro&immutable=1"))
}

fn pin(path: &Path) -> Result<Option<(File, File)>, StorageError> {
    let parent = path.parent().ok_or_else(unavailable)?;
    if parent_id(parent)?.is_none() {
        return Ok(None);
    }
    let dir = pin_file(parent, true)?.ok_or_else(unavailable)?;
    Ok(pin_file(path, false)?.map(|file| (dir, file)))
}

pub(crate) fn parent_id(parent: &Path) -> Result<Option<Id>, StorageError> {
    for component in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::symlink_metadata(component) {
            Ok(meta) if meta.is_dir() && !linked(&meta) => (),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(unavailable()),
        }
    }
    Ok(entry(parent, true)?.map(|v| v.0))
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn valid(meta: &fs::Metadata, directory: bool) -> bool {
    !linked(meta)
        && if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        }
}

// On Unix, closing a second descriptor would discard SQLite's process
// locks for that file. Never open another fd to inspect an active reader.
#[cfg(unix)]
pub(crate) fn entry(
    path: &Path,
    directory: bool,
) -> Result<Option<(Id, fs::Metadata)>, StorageError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if valid(&meta, directory) => Ok(Some((unix_id(&meta)?, meta))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(unavailable()),
    }
}

#[cfg(not(unix))]
pub(crate) fn entry(
    path: &Path,
    directory: bool,
) -> Result<Option<(Id, fs::Metadata)>, StorageError> {
    pin_file(path, directory)?
        .map(|file| Ok((id(&file)?, file.metadata()?)))
        .transpose()
}

fn pin_file(path: &Path, directory: bool) -> Result<Option<File>, StorageError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if valid(&meta, directory) => (),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        _ => return Err(unavailable()),
    }
    let mut opts = File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    }
    let file = opts.open(path)?;
    if !valid(&file.metadata()?, directory) {
        return Err(unavailable());
    }
    id(&file)?;
    Ok(Some(file))
}

#[cfg(unix)]
pub(in crate::repository) fn id(file: &File) -> io::Result<Id> {
    unix_id(&file.metadata()?)
}

#[cfg(unix)]
fn unix_id(meta: &fs::Metadata) -> io::Result<Id> {
    use std::os::unix::fs::MetadataExt;
    if meta.is_file() && meta.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((meta.dev(), meta.ino()))
}

#[cfg(windows)]
pub(in crate::repository) fn id(file: &File) -> io::Result<Id> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed file is live and info is a writable output buffer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if file.metadata()?.is_file() && info.nNumberOfLinks != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((
        info.dwVolumeSerialNumber.into(),
        u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    ))
}

#[cfg(not(any(windows, unix)))]
pub(in crate::repository) fn id(_: &File) -> io::Result<Id> {
    Err(io::ErrorKind::Unsupported.into())
}
