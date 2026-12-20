//! The workspace guard owns containment and permission requests. The local
//! excerpt additionally pins the named file identity across approval,
//! reading and insertion. No raw read output or file paths reach errors.
use opencode_core::{PermissionAction, ToolContext, ToolError};
use opencode_tools::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};
use std::{fs::File, path::Path, time::SystemTime};

use super::{format_lines, valid_relative, Lines, Snippet, STALE, TOO_LONG, UNSUPPORTED};

const FILE_LIMIT: usize = 4 * 1024 * 1024;
const DENIED: &str = "Read denied or cancelled. No text was added.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Stamp {
    device: u64,
    file: u64,
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    change: (i64, i64),
}

#[cfg(unix)]
fn identify(meta: &std::fs::Metadata) -> Result<Stamp, &'static str> {
    use std::os::unix::fs::MetadataExt;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(UNSUPPORTED);
    }
    Ok(Stamp {
        device: meta.dev(),
        file: meta.ino(),
        length: meta.len(),
        modified: meta.modified().map_err(|_| STALE)?,
        change: (meta.ctime(), meta.ctime_nsec()),
    })
}

#[cfg(windows)]
fn identify(file: &File) -> Result<Stamp, &'static str> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the borrowed file owns a live handle and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(STALE);
    }
    // SAFETY: the successful call initialized every field.
    let info = unsafe { info.assume_init() };
    if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || info.nNumberOfLinks != 1
    {
        return Err(UNSUPPORTED);
    }
    let meta = file.metadata().map_err(|_| STALE)?;
    if !meta.is_file() {
        return Err(UNSUPPORTED);
    }
    Ok(Stamp {
        device: info.dwVolumeSerialNumber.into(),
        file: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        length: meta.len(),
        modified: meta.modified().map_err(|_| STALE)?,
    })
}

#[cfg(unix)]
fn stamp(path: &Path) -> Result<Stamp, &'static str> {
    identify(&std::fs::symlink_metadata(path).map_err(|_| STALE)?)
}

#[cfg(windows)]
fn stamp(path: &Path) -> Result<Stamp, &'static str> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };
    // Query file identity without requesting read-data access before consent.
    let handle = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| STALE)?;
    identify(&handle)
}

fn verify(path: &Path, file: &File, expected: Stamp) -> Result<(), &'static str> {
    #[cfg(unix)]
    let opened = identify(&file.metadata().map_err(|_| STALE)?)?;
    #[cfg(windows)]
    let opened = identify(file)?;
    if opened != expected || stamp(path)? != expected {
        return Err(STALE);
    }
    Ok(())
}

#[cfg(unix)]
fn open(path: &Path) -> Result<File, &'static str> {
    use std::{
        ffi::CString,
        os::unix::{
            ffi::OsStrExt,
            io::{AsRawFd, FromRawFd},
        },
        path::Component,
    };
    let mut current = File::open("/").map_err(|_| STALE)?;
    let mut parts = path.components().peekable();
    if !matches!(parts.next(), Some(Component::RootDir)) {
        return Err(STALE);
    }
    while let Some(component) = parts.next() {
        let Component::Normal(value) = component else {
            return Err(STALE);
        };
        let name = CString::new(value.as_bytes()).map_err(|_| STALE)?;
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: current owns the descriptor for the full call. The name
        // is a single NUL-terminated component and no creation is requested.
        let fd = unsafe { libc::openat(current.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(STALE);
        }
        // SAFETY: openat returned a distinct descriptor owned only here.
        current = unsafe { File::from_raw_fd(fd) };
    }
    Ok(current)
}

#[cfg(windows)]
fn open(path: &Path) -> Result<File, &'static str> {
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
            .map_err(|_| STALE)?;
        let meta = handle.metadata().map_err(|_| STALE)?;
        if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(UNSUPPORTED);
        }
        // Deny delete sharing until the child handle has been obtained.
        held.push(handle);
    }
    let handle = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| STALE)?;
    drop(held);
    Ok(handle)
}

fn inspect(ctx: &ToolContext, path: &str) -> Result<(GuardedPath, Stamp), &'static str> {
    if !valid_relative(path) || ctx.cancel.is_cancelled() {
        return Err(STALE);
    }
    let guarded = guard_workspace_path(ctx, path).map_err(|_| UNSUPPORTED)?;
    if DenyFilter::new(ctx, PermissionAction::Glob)
        .map_err(|_| STALE)?
        .blocked(&guarded)
    {
        return Err(DENIED);
    }
    if guarded.logical != ctx.workspace_root.join(path)
        || crate::runtime::strip_verbatim_prefix(guarded.canonical.clone()) != guarded.logical
    {
        return Err(UNSUPPORTED);
    }
    for ancestor in guarded.logical.ancestors().skip(1) {
        let meta = ancestor.symlink_metadata().map_err(|_| STALE)?;
        if !meta.is_dir() {
            return Err(UNSUPPORTED);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(UNSUPPORTED);
            }
        }
        if ancestor == ctx.workspace_root {
            break;
        }
    }
    let stamp = stamp(&guarded.logical)?;
    if stamp.length > FILE_LIMIT as u64 {
        return Err(TOO_LONG);
    }
    Ok((guarded, stamp))
}

pub(in crate::tui) async fn authorize(
    ctx: &ToolContext,
    path: String,
) -> Result<Stamp, &'static str> {
    let context = ctx.clone();
    let (guarded, stamp) = tokio::task::spawn_blocking(move || inspect(&context, &path))
        .await
        .map_err(|_| STALE)??;
    tokio::select! {
        biased;
        _=ctx.cancel.cancelled()=>Err(DENIED),
        decision=guarded.check_permission(ctx,PermissionAction::Read)=>match decision {
            Ok(())=>Ok(stamp),
            Err(ToolError::PermissionDenied{..}|ToolError::Cancelled)=>Err(DENIED),
            Err(_)=>Err(UNSUPPORTED),
        }
    }
}

pub(in crate::tui) fn unchanged(ctx: &ToolContext, path: &str, expected: Stamp) -> bool {
    inspect(ctx, path).is_ok_and(|(_, current)| current == expected)
}

pub(in crate::tui) fn read(
    ctx: &ToolContext,
    path: &str,
    lines: Lines,
    expected: Stamp,
) -> Result<Snippet, &'static str> {
    let (guarded, current) = inspect(ctx, path)?;
    if expected != current {
        return Err(STALE);
    }
    let file = open(&guarded.logical)?;
    verify(&guarded.logical, &file, expected)?;
    if ctx.cancel.is_cancelled() {
        return Err(DENIED);
    }
    let bytes = crate::cli::attachments::read_opened(&file, FILE_LIMIT).map_err(|_| UNSUPPORTED)?;
    verify(&guarded.logical, &file, expected)?;
    if !unchanged(ctx, path, expected) {
        return Err(STALE);
    }
    let (content, plain) = format_lines(path, lines, &bytes)?;
    Ok(Snippet {
        content: content.into(),
        plain: plain.into(),
        stamp: expected,
    })
}
