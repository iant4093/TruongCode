//! User-owned terminal preferences and explicitly saved drafts. Names are
//! fixed or derived from a workspace hash under the global data directory.
//! Validate both the path and the opened file.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
};

pub(super) struct StoreLock(pub(super) File);

impl StoreLock {
    pub(super) fn acquire(path: &Path) -> io::Result<Self> {
        let file = open(path, true)?;
        file.try_lock()
            .map_err(|_| io::Error::other("Terminal preferences are busy"))?;
        Ok(Self(file))
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        // A concurrent fork can briefly hold a duplicate file description
        // until exec. Release the lock even while that copy is still open.
        let _ = self.0.unlock();
    }
}

fn invalid() -> io::Error {
    io::Error::other("Invalid terminal preferences file")
}

fn regular(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    meta.is_file()
}

pub(super) fn open(path: &Path, lock: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !regular(&meta) => return Err(invalid()),
        Err(error) if !lock || error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !regular(&file.metadata()?) {
        return Err(invalid());
    }
    Ok(file)
}

pub(super) fn read(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match open(path, false) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if file.metadata()?.len() > limit {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid());
    }
    Ok(Some(bytes))
}

/// Called with the matching lock held, after validating any existing data.
pub(super) fn replace(directory: &Path, name: &str, bytes: &[u8], limit: u64) -> io::Result<()> {
    replace_checked(directory, name, bytes, limit, || true)
}

/// Revalidate sensitive destinations after creating the temporary file,
/// then again after sync, before replacing any previous contents.
pub(super) fn replace_checked(
    directory: &Path,
    name: &str,
    bytes: &[u8],
    limit: u64,
    current: impl Fn() -> bool,
) -> io::Result<()> {
    if bytes.len() as u64 > limit || !current() {
        return Err(invalid());
    }
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    if !current() {
        return Err(invalid());
    }
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    if !current() {
        return Err(invalid());
    }
    file.persist(directory.join(name))?;
    Ok(())
}
