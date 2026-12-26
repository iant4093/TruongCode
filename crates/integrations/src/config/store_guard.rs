//! Serialize the read/modify/replace sequence across processes. Locking
//! the destination itself would stop protecting the store after the first rename.
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{fs_util::read_optional_text, wait_for_busy_rename, ConfigError, StagedConfigFile};

fn write_error(path: &Path, source: io::Error) -> ConfigError {
    ConfigError::Write {
        path: path.to_owned(),
        source,
    }
}

fn changed(path: &Path) -> ConfigError {
    ConfigError::Invalid {
        path: path.to_owned(),
        message:
            "The credential store changed or is not a regular file. Check its location and retry."
                .into(),
    }
}

fn direct(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !metadata.is_symlink()
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn resolve(path: &Path) -> Result<PathBuf, ConfigError> {
    let dir = parent(path);
    if !dir
        .symlink_metadata()
        .is_ok_and(|info| direct(&info) && info.is_dir())
    {
        return Err(changed(path));
    }
    let resolved = dir
        .canonicalize()
        .map_err(|e| write_error(path, e))?
        .join(path.file_name().ok_or_else(|| changed(path))?);
    match resolved.symlink_metadata() {
        Ok(info) if direct(&info) && info.is_file() => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return Err(changed(path)),
    }
    Ok(resolved)
}

fn retry(start: Instant) -> io::Result<()> {
    if start.elapsed() >= Duration::from_secs(2) {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Another process is updating credentials.",
        ));
    }
    std::thread::sleep(Duration::from_millis(10));
    Ok(())
}

#[cfg(unix)]
fn acquire(dir: &Path) -> io::Result<File> {
    let handle = File::open(dir)?;
    let start = Instant::now();
    loop {
        match handle.try_lock() {
            Ok(()) => return Ok(handle),
            Err(fs::TryLockError::WouldBlock) => retry(start)?,
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

#[cfg(windows)]
fn acquire(dir: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Exclusive CREATE_NEW refuses an existing reparse point. Windows
    // removes this private lease even if its owner is killed.
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let path = dir.join(".auth-write.lock");
    let start = Instant::now();
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
        {
            Ok(handle) => return Ok(handle),
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    || matches!(error.raw_os_error(), Some(5 | 32)) =>
            {
                retry(start)?
            }
            Err(error) => return Err(error),
        }
    }
}

/// One write transaction on a local credential file. The directory lease
/// protects a sequence of reads and one replacement or removal.
pub(crate) struct StoreGuard<'a> {
    requested: &'a Path,
    pub(super) path: PathBuf,
    previous: Option<[u8; 32]>,
    _lock: File,
}

impl<'a> StoreGuard<'a> {
    /// Read-only access does not create the directory or require a write lease.
    pub(crate) fn snapshot(requested: &Path) -> Result<Option<Zeroizing<String>>, ConfigError> {
        if !Self::has_parent(requested)? {
            return Ok(None);
        }
        Ok(read_optional_text(&resolve(requested)?)?.map(Zeroizing::new))
    }

    /// Avoid creating any storage on an absent-file removal or stale update.
    pub(crate) fn has_parent(requested: &Path) -> Result<bool, ConfigError> {
        match parent(requested).symlink_metadata() {
            Ok(meta) if meta.is_dir() && direct(&meta) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            _ => Err(changed(requested)),
        }
    }

    /// Take the lease before reading the bytes used for a mutation.
    pub(crate) fn begin(
        requested: &'a Path,
    ) -> Result<(Self, Option<Zeroizing<String>>), ConfigError> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(parent(requested))
            .map_err(|e| write_error(requested, e))?;
        let path = resolve(requested)?;
        let lock = acquire(parent(&path)).map_err(|e| write_error(requested, e))?;
        let mut writer = Self {
            requested,
            path,
            previous: None,
            _lock: lock,
        };
        let text = writer.read()?;
        writer.previous = fingerprint(text.as_deref());
        Ok((writer, text))
    }

    pub(super) fn read(&self) -> Result<Option<Zeroizing<String>>, ConfigError> {
        if resolve(self.requested)? != self.path {
            return Err(changed(self.requested));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let file = self
                ._lock
                .metadata()
                .map_err(|e| write_error(self.requested, e))?;
            let dir = parent(&self.path)
                .symlink_metadata()
                .map_err(|e| write_error(self.requested, e))?;
            if !file.is_dir() || (file.dev(), file.ino()) != (dir.dev(), dir.ino()) {
                return Err(changed(self.requested));
            }
        }
        Ok(read_optional_text(&self.path)?.map(Zeroizing::new))
    }

    fn verify(&self) -> Result<(), ConfigError> {
        // Other tools may not participate in locking. Recheck the exact
        // contents and location immediately before the atomic replacement.
        if fingerprint(self.read()?.as_deref()) != self.previous {
            return Err(changed(self.requested));
        }
        Ok(())
    }
    pub(crate) fn remove(&self) -> Result<(), ConfigError> {
        self.verify()?;
        fs::remove_file(&self.path).map_err(|source| write_error(&self.path, source))
    }

    pub(crate) fn replace(&self, serialized: &str) -> Result<(), ConfigError> {
        let path = &self.path;
        let temporary_path = temporary_path_for(path);
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary_path)
            .map_err(|source| ConfigError::Write {
                path: temporary_path.to_path_buf(),
                source,
            })?;
        let stage = StagedConfigFile::new(&file, &[serialized.as_bytes()]).map_err(|source| {
            ConfigError::Write {
                path: temporary_path.clone(),
                source,
            }
        })?;
        let result = (|| {
            file.write_all(serialized.as_bytes())
                .map_err(|source| ConfigError::Write {
                    path: temporary_path.to_path_buf(),
                    source,
                })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o600))
                    .map_err(|source| ConfigError::Write {
                        path: temporary_path.to_path_buf(),
                        source,
                    })?;
            }
            file.sync_all().map_err(|source| ConfigError::Write {
                path: temporary_path.to_path_buf(),
                source,
            })?;
            drop(file);
            let start = std::time::Instant::now();
            loop {
                self.verify()?;
                stage
                    .verify(&temporary_path)
                    .map_err(|source| ConfigError::Write {
                        path: temporary_path.clone(),
                        source,
                    })?;
                match fs::rename(&temporary_path, path) {
                    Err(error) if wait_for_busy_rename(start, &error) => continue,
                    result => {
                        return result.map_err(|source| ConfigError::Write {
                            path: path.to_path_buf(),
                            source,
                        })
                    }
                }
            }
        })();
        if result.is_err() && stage.owns(&temporary_path) {
            let _ = fs::remove_file(&temporary_path);
        }
        result
    }
}

fn temporary_path_for(path: &Path) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "auth.toml".to_owned());
    path.with_file_name(format!(".{file_name}.tmp-{}", uuid::Uuid::new_v4()))
}

fn fingerprint(text: Option<&String>) -> Option<[u8; 32]> {
    text.map(|value| Sha256::digest(value.as_bytes()).into())
}

#[cfg(unix)]
impl Drop for StoreGuard<'_> {
    fn drop(&mut self) {
        // A forked child may briefly have a duplicate handle until exec.
        let _ = self._lock.unlock();
    }
}
