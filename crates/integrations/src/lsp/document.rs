//! Read a bounded snapshot of an already authorized document. A server may
//! take seconds to initialize, so retain the approved destination and check
//! it again under the document lock before sending anything.
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

/// A diagnostic refresh must not turn a one-line paged read into an unbounded
/// allocation. Larger files remain available through normal read paging.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone)]
pub(super) struct Document {
    pub(super) path: PathBuf,
    pub(super) key: PathBuf,
}

impl Document {
    pub(super) async fn resolve(root: &Path, requested: &Path) -> Option<Self> {
        let root = root.to_owned();
        let path = requested.to_owned();
        tokio::task::spawn_blocking(move || {
            let key = fs::canonicalize(&path).ok()?;
            if !key.starts_with(&root) || key == root || key.to_str().is_none() {
                return None;
            }
            let metadata = fs::symlink_metadata(&key).ok()?;
            if !metadata.is_file() || metadata.len() > MAX_BYTES {
                return None;
            }
            Some(Self { path, key })
        })
        .await
        .ok()?
    }

    pub(super) async fn read(&self) -> Option<String> {
        let document = self.clone();
        tokio::task::spawn_blocking(move || document.snapshot())
            .await
            .ok()?
    }

    fn snapshot(&self) -> Option<String> {
        if fs::canonicalize(&self.path).ok()? != self.key {
            return None;
        }
        let file = open(&self.key)?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES {
            return None;
        }
        let mut text = String::new();
        let count = file.take(MAX_BYTES + 1).read_to_string(&mut text).ok()?;
        (count as u64 <= MAX_BYTES
            && !text.contains('\0')
            && fs::canonicalize(&self.path).ok()? == self.key)
            .then_some(text)
    }
}

#[cfg(unix)]
fn open(path: &Path) -> Option<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;
    // Canonical paths start at /. Walk one component at a time so a swapped
    // parent cannot redirect a later open. Never block on a replacement FIFO.
    let mut parent = File::open("/").ok()?;
    let mut components = path.components().peekable();
    if components.next()? != Component::RootDir {
        return None;
    }
    while let Some(part) = components.next() {
        let Component::Normal(name) = part else {
            return None;
        };
        let name = CString::new(name.as_bytes()).ok()?;
        let mut flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        if components.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: the parent descriptor and the single NUL-terminated
        // component live through this call. No creation flags are set.
        let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        // SAFETY: openat succeeded and this is the sole transfer of ownership.
        parent = unsafe { File::from_raw_fd(fd) };
    }
    Some(parent)
}

#[cfg(windows)]
fn open(path: &Path) -> Option<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    // Keep parent handles open without delete sharing while opening the
    // next component. Reject junctions and other reparse points as well.
    let mut parents = Vec::new();
    for parent in path
        .parent()?
        .ancestors()
        .filter(|p| p.file_name().is_some())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let directory = File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(parent)
            .ok()?;
        let meta = directory.metadata().ok()?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        parents.push(directory);
    }
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    (file.metadata().ok()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0).then_some(file)
}

#[cfg(not(any(unix, windows)))]
fn open(_: &Path) -> Option<File> {
    None
}
