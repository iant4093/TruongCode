//! Untracked content is read by this process. Do not follow a directory
//! redirect, block on a substituted FIFO or return bytes from a replaced file.
use super::{validate_relative_path, MAX_REVIEW_UNTRACKED_READ};
use std::{
    fs::{self, File},
    io::Read,
    path::Path,
};

pub(super) enum Contents {
    File(Vec<u8>),
    Link(String),
}

pub(super) fn read(root: &Path, relative: &str) -> Option<Contents> {
    let path = validate_relative_path(relative).ok()?;
    if path
        .components()
        .any(|item| item.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return None;
    }
    let absolute = root.join(&path);
    let parent = absolute.parent()?;
    if fs::canonicalize(parent).ok()? != parent {
        return None;
    }
    let contents = platform::read(root, &path)?;
    (fs::canonicalize(parent).ok()? == parent).then_some(contents)
}

fn bytes(file: &File) -> Option<Contents> {
    let mut data = Vec::new();
    file.take(MAX_REVIEW_UNTRACKED_READ as u64)
        .read_to_end(&mut data)
        .ok()?;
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

    fn same(a: &fs::Metadata, b: &fs::Metadata) -> bool {
        a.dev() == b.dev()
            && a.ino() == b.ino()
            && a.len() == b.len()
            && a.ctime() == b.ctime()
            && a.ctime_nsec() == b.ctime_nsec()
            && a.mtime() == b.mtime()
            && a.mtime_nsec() == b.mtime_nsec()
    }

    pub(super) fn read(root: &Path, path: &Path) -> Option<Contents> {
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
            // Keep Git's link text only. Never open the target.
            let mut target = vec![0u8; MAX_REVIEW_UNTRACKED_READ];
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
            let content = bytes(&file)?;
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

    pub(super) fn read(root: &Path, path: &Path) -> Option<Contents> {
        let mut parent = root.to_owned();
        let mut pins = vec![open(root, true)?];
        for component in path.parent()?.iter() {
            parent.push(component);
            pins.push(open(&parent, true)?);
        }
        let absolute = root.join(path);
        if fs::symlink_metadata(&absolute).ok()?.is_symlink() {
            // Opening a reparse point by name with read_link retrieves the
            // stored target, never file contents at the far end.
            let target = fs::read_link(&absolute).ok()?;
            return Some(Contents::Link(target.to_string_lossy().into_owned()));
        }
        let file = open(&absolute, false)?;
        let before = stamp(&file)?;
        let data = bytes(&file)?;
        (before == stamp(&file)?).then_some(data)
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;
    pub(super) fn read(_root: &Path, _path: &Path) -> Option<Contents> {
        None
    }
}
