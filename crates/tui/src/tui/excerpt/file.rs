//! The workspace guard owns containment and permission requests. The local
//! excerpt additionally pins the named file identity across approval,
//! reading and insertion. No raw read output or file paths reach errors.
use opencode_core::{PermissionAction, ToolContext, ToolError};
use opencode_tools::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};
use std::{fs::File, path::Path, time::SystemTime};

use super::{
    format_lines, valid_relative, Snippet, Source, DRAFT_LIMIT, STALE, TOO_LONG, UNSUPPORTED,
};
use crate::local_context::{is_link, LocalContext, MAX_CONTEXT_BYTES, MAX_LISTED_ENTRIES};

const FILE_LIMIT: usize = 4 * 1024 * 1024;
const TOO_MUCH: &str = "Text must fit a 64 KiB, 1,000-line draft. Choose a smaller folder or use @file#2-8 for a range.";
const FOLDER: &str = "Select a local folder with visible, readable names and no links in its path.";
const DENIED: &str = "Read denied or cancelled. No text was added.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Stamp {
    directory: bool,
    device: u64,
    file: u64,
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    change: (i64, i64),
}

#[cfg(unix)]
fn identify(meta: &std::fs::Metadata, directory: bool) -> Result<Stamp, &'static str> {
    use std::os::unix::fs::MetadataExt;
    if directory && !meta.is_dir() || !directory && (!meta.is_file() || meta.nlink() != 1) {
        return Err(UNSUPPORTED);
    }
    Ok(Stamp {
        directory,
        device: meta.dev(),
        file: meta.ino(),
        length: meta.len(),
        modified: meta.modified().map_err(|_| STALE)?,
        change: (meta.ctime(), meta.ctime_nsec()),
    })
}

#[cfg(windows)]
fn identify(file: &File, directory: bool) -> Result<Stamp, &'static str> {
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
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(UNSUPPORTED);
    }
    let meta = file.metadata().map_err(|_| STALE)?;
    if !directory && !meta.is_file() {
        return Err(UNSUPPORTED);
    }
    Ok(Stamp {
        directory,
        device: info.dwVolumeSerialNumber.into(),
        file: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        length: meta.len(),
        modified: meta.modified().map_err(|_| STALE)?,
    })
}

#[cfg(unix)]
fn stamp(path: &Path, directory: bool) -> Result<Stamp, &'static str> {
    identify(
        &std::fs::symlink_metadata(path).map_err(|_| STALE)?,
        directory,
    )
}

#[cfg(windows)]
fn stamp(path: &Path, directory: bool) -> Result<Stamp, &'static str> {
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
        .map_err(|_| STALE)?;
    identify(&handle, directory)
}

fn verify(path: &Path, file: &File, expected: Stamp) -> Result<(), &'static str> {
    #[cfg(unix)]
    let opened = identify(&file.metadata().map_err(|_| STALE)?, expected.directory)?;
    #[cfg(windows)]
    let opened = identify(file, expected.directory)?;
    if opened != expected || stamp(path, expected.directory)? != expected {
        return Err(STALE);
    }
    Ok(())
}

#[cfg(unix)]
fn open(path: &Path, directory: bool) -> Result<File, &'static str> {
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
        if directory || parts.peek().is_some() {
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
fn open(path: &Path, directory: bool) -> Result<File, &'static str> {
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
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        )
        .open(path)
        .map_err(|_| STALE)?;
    drop(held);
    Ok(handle)
}

fn inspect(
    ctx: &ToolContext,
    path: &str,
    directory: bool,
) -> Result<(GuardedPath, Stamp), &'static str> {
    if !(valid_relative(path) || directory && path == ".") || ctx.cancel.is_cancelled() {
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
    let stamp = stamp(&guarded.logical, directory)?;
    if !directory && stamp.length > FILE_LIMIT as u64 {
        return Err(TOO_LONG);
    }
    Ok((guarded, stamp))
}

pub(in crate::tui) async fn authorize(
    ctx: &ToolContext,
    path: String,
    source: Source,
) -> Result<Stamp, &'static str> {
    let context = ctx.clone();
    let (guarded, stamp) =
        tokio::task::spawn_blocking(move || inspect(&context, &path, source.directory()))
            .await
            .map_err(|_| STALE)??;
    if source.context() && !stamp.directory && stamp.length > DRAFT_LIMIT as u64 {
        return Err(TOO_MUCH);
    }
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

pub(in crate::tui) fn unchanged(ctx: &ToolContext, path: &str, snippet: &Snippet) -> bool {
    if !inspect(ctx, path, snippet.stamp.directory)
        .is_ok_and(|(_, current)| current == snippet.stamp)
    {
        return false;
    }
    snippet.children.is_empty()
        || DenyFilter::new(ctx, PermissionAction::Glob)
            .is_ok_and(|filter| snippet.children.iter().all(|child| !filter.blocked(child)))
}

fn visible_child(entry: &std::fs::DirEntry) -> Result<Option<(String, bool)>, &'static str> {
    let name = entry.file_name().into_string().map_err(|_| FOLDER)?;
    if !valid_relative(&name) {
        return Ok(None);
    }
    // Never canonicalize through an entry that is itself a link.
    let kind = entry.file_type().map_err(|_| STALE)?;
    if !kind.is_dir() && !kind.is_file() {
        return Ok(None);
    }
    let meta = entry.path().symlink_metadata().map_err(|_| STALE)?;
    if is_link(&meta) || meta.is_dir() != kind.is_dir() || meta.is_file() != kind.is_file() {
        return Ok(None);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
        };
        if meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
            return Ok(None);
        }
    }
    Ok(Some((name, kind.is_dir())))
}

fn listing(
    ctx: &ToolContext,
    path: &Path,
    opened: &File,
    expected: Stamp,
) -> Result<Snippet, &'static str> {
    let filter = DenyFilter::new(ctx, PermissionAction::Glob).map_err(|_| STALE)?;
    let entries = std::fs::read_dir(path).map_err(|_| FOLDER)?;
    // Keep the no-follow descriptor open across enumeration and reject
    // changes to the named folder before using any of the names.
    verify(path, opened, expected)?;
    let mut names = Vec::new();
    let mut found = false;
    let mut children = Vec::new();
    for (index, result) in entries.enumerate() {
        if ctx.cancel.is_cancelled() {
            return Err(DENIED);
        }
        if index >= 8192 {
            return Err(TOO_MUCH);
        }
        found = true;
        let entry = result.map_err(|_| STALE)?;
        let Some((name, folder)) = visible_child(&entry)? else {
            continue;
        };
        let logical = path.join(&name);
        let child =
            guard_workspace_path(ctx, logical.to_str().ok_or(FOLDER)?).map_err(|_| STALE)?;
        if child.logical != logical
            || crate::runtime::strip_verbatim_prefix(child.canonical.clone()) != logical
            || filter.blocked(&child)
        {
            continue;
        }
        if names.len() >= MAX_LISTED_ENTRIES {
            return Err(TOO_MUCH);
        }
        children.push(child);
        names.push((name, folder));
    }
    // A truly empty folder has an explicit representation. If everything
    // was filtered, do not attach a misleading listing or leak names.
    if found && names.is_empty() {
        return Err(FOLDER);
    }
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("project");
    let value = LocalContext::directory(name, names).map_err(|_| FOLDER)?;
    context_snippet(value, expected, children)
}

fn context_snippet(
    value: LocalContext,
    stamp: Stamp,
    children: Vec<GuardedPath>,
) -> Result<Snippet, &'static str> {
    let content = value.formatted();
    if content.len() + 2 > DRAFT_LIMIT || content.lines().count() + 1 > 1000 {
        return Err(TOO_MUCH);
    }
    Ok(Snippet {
        content: content.into(),
        plain: value.text().into(),
        stamp,
        children: children.into(),
    })
}

pub(in crate::tui) fn read(
    ctx: &ToolContext,
    path: &str,
    source: Source,
    expected: Stamp,
) -> Result<Snippet, &'static str> {
    let (guarded, current) = inspect(ctx, path, source.directory())?;
    if expected != current {
        return Err(STALE);
    }
    let file = open(&guarded.logical, expected.directory)?;
    verify(&guarded.logical, &file, expected)?;
    if ctx.cancel.is_cancelled() {
        return Err(DENIED);
    }
    let snippet = match source {
        Source::Context {
            directory: true, ..
        } => listing(ctx, &guarded.logical, &file, expected)?,
        Source::Context {
            directory: false, ..
        } => {
            let bytes =
                crate::cli::attachments::read_opened(&file, DRAFT_LIMIT.min(MAX_CONTEXT_BYTES))
                    .map_err(|_| UNSUPPORTED)?;
            let text = String::from_utf8(bytes).map_err(|_| UNSUPPORTED)?;
            let name = guarded
                .logical
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or(UNSUPPORTED)?;
            let value = LocalContext::file(name, text).map_err(|_| UNSUPPORTED)?;
            context_snippet(value, expected, Vec::new())?
        }
        Source::Range(lines) => {
            let bytes =
                crate::cli::attachments::read_opened(&file, FILE_LIMIT).map_err(|_| UNSUPPORTED)?;
            let (content, plain) = format_lines(path, lines, &bytes)?;
            Snippet {
                content: content.into(),
                plain: plain.into(),
                stamp: expected,
                children: Vec::new().into(),
            }
        }
    };
    verify(&guarded.logical, &file, expected)?;
    if !unchanged(ctx, path, &snippet) {
        return Err(STALE);
    }
    Ok(snippet)
}
