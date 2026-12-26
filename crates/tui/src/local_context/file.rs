//! File identity and no-follow open helpers. Callers must confirm scope
//! and permissions first, then verify the handle against the named object
//! before and after reading it. This module does not grant access.
use std::{fs::File, path::Path, time::SystemTime};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdentityError {
    Changed,
    Unsupported,
}
use IdentityError::{Changed, Unsupported};
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) directory: bool,
    device: u64,
    file: u64,
    pub(crate) length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    change: (i64, i64),
}

impl Stamp {
    /// Folder identity survives unrelated sibling writes. Ordinary file
    /// verification still uses the complete stamp, including change times.
    pub(crate) fn same_object(self, other: Self) -> bool {
        self.directory == other.directory && self.device == other.device && self.file == other.file
    }
}

#[cfg(unix)]
fn identify(meta: &std::fs::Metadata, directory: bool) -> Result<Stamp, IdentityError> {
    use std::os::unix::fs::MetadataExt;
    if directory && !meta.is_dir() || !directory && (!meta.is_file() || meta.nlink() != 1) {
        return Err(Unsupported);
    }
    Ok(Stamp {
        directory,
        device: meta.dev(),
        file: meta.ino(),
        length: meta.len(),
        modified: meta.modified().map_err(|_| Changed)?,
        change: (meta.ctime(), meta.ctime_nsec()),
    })
}

#[cfg(windows)]
fn identify(file: &File, directory: bool) -> Result<Stamp, IdentityError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the borrowed file owns a live handle and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(Changed);
    }
    // SAFETY: the successful call initialized every field.
    let info = unsafe { info.assume_init() };
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(Unsupported);
    }
    let meta = file.metadata().map_err(|_| Changed)?;
    if !directory && !meta.is_file() {
        return Err(Unsupported);
    }
    Ok(Stamp {
        directory,
        device: info.dwVolumeSerialNumber.into(),
        file: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        length: meta.len(),
        modified: meta.modified().map_err(|_| Changed)?,
    })
}

#[cfg(unix)]
pub(crate) fn stamp(path: &Path, directory: bool) -> Result<Stamp, IdentityError> {
    identify(
        &std::fs::symlink_metadata(path).map_err(|_| Changed)?,
        directory,
    )
}

#[cfg(windows)]
pub(crate) fn stamp(path: &Path, directory: bool) -> Result<Stamp, IdentityError> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };
    // Query file identity without requesting read-data access before consent.
    let handle = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        )
        .open(path)
        .map_err(|_| Changed)?;
    identify(&handle, directory)
}

pub(crate) fn verify(path: &Path, file: &File, expected: Stamp) -> Result<(), IdentityError> {
    #[cfg(unix)]
    let opened = identify(&file.metadata().map_err(|_| Changed)?, expected.directory)?;
    #[cfg(windows)]
    let opened = identify(file, expected.directory)?;
    if opened != expected || stamp(path, expected.directory)? != expected {
        return Err(Changed);
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn open(path: &Path, directory: bool) -> Result<File, IdentityError> {
    use std::{
        ffi::CString,
        os::unix::{
            ffi::OsStrExt,
            io::{AsRawFd, FromRawFd},
        },
        path::Component,
    };
    let mut current = File::open("/").map_err(|_| Changed)?;
    let mut parts = path.components().peekable();
    if !matches!(parts.next(), Some(Component::RootDir)) {
        return Err(Changed);
    }
    while let Some(component) = parts.next() {
        let Component::Normal(value) = component else {
            return Err(Changed);
        };
        let name = CString::new(value.as_bytes()).map_err(|_| Changed)?;
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if directory || parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: current owns the descriptor for the full call. The name
        // is a single NUL-terminated component and no creation is requested.
        let fd = unsafe { libc::openat(current.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(Changed);
        }
        // SAFETY: openat returned a distinct descriptor owned only here.
        current = unsafe { File::from_raw_fd(fd) };
    }
    Ok(current)
}

#[cfg(windows)]
pub(crate) fn open(path: &Path, directory: bool) -> Result<File, IdentityError> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let ancestors: Vec<_> = path
        .ancestors()
        .skip(1)
        .filter(|p| p.file_name().is_some())
        .collect();
    let mut held = Vec::new();
    for parent in ancestors.into_iter().rev() {
        let handle = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(parent)
            .map_err(|_| Changed)?;
        let meta = handle.metadata().map_err(|_| Changed)?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Unsupported);
        }
        // Deny delete sharing until the child handle has been obtained.
        held.push(handle);
    }
    let handle = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        )
        .open(path)
        .map_err(|_| Changed)?;
    drop(held);
    Ok(handle)
}
