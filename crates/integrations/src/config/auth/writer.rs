//! Serialize the read/modify/replace sequence across processes. Locking
//! auth.toml itself would stop protecting the store after the first rename.
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{parse_auth_file, read_optional_text, AuthFile, ConfigError};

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

pub(super) struct Writer<'a> {
    requested: &'a Path,
    pub(super) path: PathBuf,
    previous: Option<[u8; 32]>,
    _lock: File,
}

impl<'a> Writer<'a> {
    pub(super) fn open(requested: &'a Path) -> Result<(Self, AuthFile), ConfigError> {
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
        let auth = match text {
            Some(text) => parse_auth_file(requested, &text)?,
            None => AuthFile::default(),
        };
        Ok((writer, auth))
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

    pub(super) fn verify(&self) -> Result<(), ConfigError> {
        // Other tools may not participate in locking. Recheck the exact
        // contents and location immediately before the atomic replacement.
        if fingerprint(self.read()?.as_deref()) != self.previous {
            return Err(changed(self.requested));
        }
        Ok(())
    }
}

fn fingerprint(text: Option<&String>) -> Option<[u8; 32]> {
    text.map(|value| Sha256::digest(value.as_bytes()).into())
}

#[cfg(unix)]
impl Drop for Writer<'_> {
    fn drop(&mut self) {
        // A forked child may briefly have a duplicate handle until exec.
        let _ = self._lock.unlock();
    }
}
