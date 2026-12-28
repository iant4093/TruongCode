//! Bounded reads relative to a canonical workspace. Never follow a directory
//! redirect, block on a substituted FIFO or return bytes from a replaced file.
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

pub(super) enum Contents {
    File(Vec<u8>),
    Link(String),
}

/// Read at most `limit` bytes from an existing regular file. Pass an already
/// canonicalized workspace root and a plain relative path under that root.
/// Resolve any permitted in-workspace aliases *before* calling this method.
/// Fail closed on links, device files, unexpected replacements or I/O errors.
pub fn read_regular_prefix(root: &Path, path: &Path, limit: usize) -> Option<Vec<u8>> {
    match read(root, path, limit, false)? {
        Contents::File(data) => Some(data),
        Contents::Link(_) => None,
    }
}

/// Pin a SQLite write-ahead log for admission. The caller checks the
/// admitted identities and reads two full headers on the same handle.
/// Ordinary reads above still require an unchanged file, including length.
pub(super) fn open_wal(root: &Path, name: &std::ffi::OsStr) -> Option<(File, File)> {
    let leaf = Path::new(name);
    if leaf.file_name() != Some(name)
        || !name.as_encoded_bytes().ends_with(b"-wal")
        || !root.is_absolute()
        || fs::canonicalize(root).ok()? != root
    {
        return None;
    }
    #[cfg(windows)]
    if name.to_str()?.contains(':') {
        return None;
    }
    let pair = platform::open_wal(root, name)?;
    (fs::canonicalize(root).ok()? == root).then_some(pair)
}

/// Hold a local drive and every ancestor of a new file without delete sharing.
/// Supply a canonical drive root and a previously validated relative filename
/// (including Windows device and stream checks). Never opens the leaf. Keep
/// the returned handles alive through both the temporary write and publication.
#[cfg(windows)]
pub fn pin_local_parent(root: &Path, path: &Path) -> Option<Vec<File>> {
    use std::path::{Component, Prefix};
    let mut drive = root.components();
    if !matches!(drive.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)))
        || drive.next() != Some(Component::RootDir)
        || drive.next().is_some()
        || path.as_os_str().is_empty()
        || !path.components().all(|part| matches!(part, Component::Normal(name)
            if name.to_str().is_some_and(|s| !s.contains([':', '/', '\\']) && !s.ends_with(['.', ' ']))))
    {
        return None;
    }
    platform::pin_parent(root, path)
}

/// Git renders the link contents as text, never the bytes at its destination.
pub(crate) fn read_with_links(root: &Path, path: &Path, limit: usize) -> Option<Contents> {
    read(root, path, limit, true)
}

fn read(root: &Path, path: &Path, limit: usize, links: bool) -> Option<Contents> {
    if !root.is_absolute()
        || path.as_os_str().is_empty()
        || !path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        || limit > 32 * 1024 * 1024 + 1
    {
        return None;
    }
    let absolute = root.join(path);
    let parent = absolute.parent()?;
    if fs::canonicalize(parent).ok()? != parent {
        return None;
    }
    let contents = platform::read(root, path, limit, links)?;
    (fs::canonicalize(parent).ok()? == parent).then_some(contents)
}

fn bytes(file: &File, limit: usize) -> Option<Contents> {
    let mut data = Vec::new();
    file.take(limit as u64).read_to_end(&mut data).ok()?;
    Some(Contents::File(data))
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        ffi::{CString, OsStr},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt},
            },
        },
    };

    const FLAGS: i32 = libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;

    fn open(parent: &File, name: &OsStr, flags: i32) -> Option<File> {
        let name = CString::new(name.as_bytes()).ok()?;
        // SAFETY: parent and the NUL-terminated component outlive the call.
        // Only read-only flags are used, without O_CREAT.
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | FLAGS | flags,
            )
        };
        if fd < 0 {
            return None;
        }
        // SAFETY: a successful openat gives us a uniquely owned descriptor.
        Some(unsafe { File::from_raw_fd(fd) })
    }

    pub(super) fn open_wal(root: &Path, name: &OsStr) -> Option<(File, File)> {
        let dir = File::options()
            .read(true)
            .custom_flags(FLAGS | libc::O_DIRECTORY)
            .open(root)
            .ok()?;
        let before = fs::symlink_metadata(root.join(name)).ok()?;
        if !before.is_file() || before.nlink() != 1 {
            return None;
        }
        let file = open(&dir, name, 0)?;
        let meta = file.metadata().ok()?;
        (meta.is_file()
            && meta.nlink() == 1
            && before.dev() == meta.dev()
            && before.ino() == meta.ino())
        .then_some((dir, file))
    }

    fn same(a: &fs::Metadata, b: &fs::Metadata) -> bool {
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.len() == b.len()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
            && a.mtime() == b.mtime()
            && a.mtime_nsec() == b.mtime_nsec()
    }

    pub(super) fn read(root: &Path, path: &Path, limit: usize, links: bool) -> Option<Contents> {
        let absolute = root.join(path);
        let mut dir = File::options()
            .read(true)
            .custom_flags(FLAGS | libc::O_DIRECTORY)
            .open(root)
            .ok()?;
        for component in path.parent()?.iter() {
            dir = open(&dir, component, libc::O_DIRECTORY)?;
        }
        let before = fs::symlink_metadata(&absolute).ok()?;
        let name = path.file_name()?;
        let data = if before.is_symlink() {
            if !links {
                return None;
            }
            // Keep Git's link text only. Never open the target.
            let mut target = vec![0u8; limit];
            let name = CString::new(name.as_bytes()).ok()?;
            // SAFETY: the directory descriptor and name live through the call
            // and target is writable for exactly its supplied length.
            let n = unsafe {
                libc::readlinkat(
                    dir.as_raw_fd(),
                    name.as_ptr(),
                    target.as_mut_ptr().cast(),
                    target.len(),
                )
            };
            let n = usize::try_from(n).ok()?;
            if n >= target.len() {
                return None;
            }
            Contents::Link(String::from_utf8_lossy(&target[..n]).into_owned())
        } else {
            if !before.is_file() || before.nlink() != 1 {
                return None;
            }
            let file = open(&dir, name, 0)?;
            if !same(&before, &file.metadata().ok()?) {
                return None;
            }
            let content = bytes(&file, limit)?;
            if !same(&before, &file.metadata().ok()?) {
                return None;
            }
            content
        };
        same(&before, &fs::symlink_metadata(absolute).ok()?).then_some(data)
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };

    fn open(path: &Path, dir: bool) -> Option<File> {
        // Excluding FILE_SHARE_DELETE keeps the checked component in place
        // while child handles are opened, including across directory junctions.
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || if dir { !meta.is_dir() } else { !meta.is_file() }
        {
            return None;
        }
        Some(file)
    }

    pub(super) fn open_wal(root: &Path, name: &std::ffi::OsStr) -> Option<(File, File)> {
        let dir = open(root, true)?;
        let file = open(&root.join(name), false)?;
        stamp(&file)?;
        Some((dir, file))
    }

    fn stamp(file: &File) -> Option<(u64, u64, u64)> {
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the borrowed file owns a live handle and info is writable.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return None;
        }
        // SAFETY: the successful call initialized every field.
        let info = unsafe { info.assume_init() };
        if info.nNumberOfLinks != 1 || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        let meta = file.metadata().ok()?;
        Some((
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
            meta.len(),
            meta.last_write_time(),
        ))
    }

    pub(super) fn pin_parent(root: &Path, path: &Path) -> Option<Vec<File>> {
        let mut parent = root.to_owned();
        let mut pins = vec![open(root, true)?];
        for component in path.parent()?.iter() {
            parent.push(component);
            pins.push(open(&parent, true)?);
        }
        Some(pins)
    }

    pub(super) fn read(root: &Path, path: &Path, limit: usize, links: bool) -> Option<Contents> {
        let _pins = pin_parent(root, path)?;
        let absolute = root.join(path);
        if fs::symlink_metadata(&absolute).ok()?.is_symlink() {
            if !links {
                return None;
            }
            // Opening a reparse point by name with read_link retrieves the
            // stored target, never file contents at the far end.
            let target = fs::read_link(&absolute).ok()?;
            return Some(Contents::Link(target.to_string_lossy().into_owned()));
        }
        let file = open(&absolute, false)?;
        let before = stamp(&file)?;
        let data = bytes(&file, limit)?;
        (before == stamp(&file)?).then_some(data)
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;
    pub(super) fn open_wal(_root: &Path, _name: &std::ffi::OsStr) -> Option<(File, File)> {
        None
    }

    pub(super) fn read(
        _root: &Path,
        _path: &Path,
        _limit: usize,
        _links: bool,
    ) -> Option<Contents> {
        None
    }
}
