//! The workspace guard owns containment and permission requests. The local
//! excerpt additionally pins the named file identity across approval,
//! reading and insertion. No raw read output or file paths reach errors.
pub(in crate::tui) use crate::local_context::file::Stamp;
use crate::local_context::file::{open, stamp, verify, IdentityError};
use opencode_core::{PermissionAction, ToolContext, ToolError};
use opencode_tools::path_guard::{guard_workspace_path, DenyFilter, GuardedPath};
use std::{fs::File, path::Path, time::Instant};

use super::{
    format_lines, valid_relative, Snippet, Source, DRAFT_LIMIT, STALE, TOO_LONG, UNSUPPORTED,
};
use crate::local_context::{
    is_link, LocalContext, MAX_CONTEXT_BYTES, MAX_LISTED_ENTRIES, MAX_SCANNED,
};
use crate::tui::completions::{context_children, MAX_SEARCH_CANDIDATES, METADATA_CHECK_BUDGET};

const FILE_LIMIT: usize = 4 * 1024 * 1024;
const TOO_MUCH: &str = "Text must fit a 64 KiB, 1,000-line draft. Choose a smaller folder or use @file#2-8 for a range.";
const FOLDER: &str = "Select a local folder with visible, readable names and no links in its path.";
const DENIED: &str = "Read denied or cancelled. No text was added.";

fn report(error: IdentityError) -> &'static str {
    match error {
        IdentityError::Changed => STALE,
        IdentityError::Unsupported => UNSUPPORTED,
    }
}

pub(in crate::tui) fn inspect(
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
    let stamp = stamp(&guarded.logical, directory).map_err(report)?;
    if !directory && stamp.length > FILE_LIMIT as u64 {
        return Err(TOO_LONG);
    }
    Ok((guarded, stamp))
}

pub(in crate::tui) async fn authorize(
    ctx: &ToolContext,
    path: String,
    source: Source,
    picked: Option<(Stamp, impl FnOnce() -> bool + Send + 'static)>,
) -> Result<Stamp, &'static str> {
    let context = ctx.clone();
    let (guarded, stamp) = tokio::task::spawn_blocking(move || {
        let (guarded, stamp) = inspect(&context, &path, source.directory())?;
        if picked.is_some_and(|(expected, current)| expected != stamp || !current()) {
            return Err(STALE);
        }
        Ok((guarded, stamp))
    })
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

/// Ignore files are opened by the walker, not by visible_child. Reject
/// linked and special policy files and detect changes during enumeration.
fn policy_snapshot(
    ctx: &ToolContext,
    path: &Path,
    deadline: Instant,
) -> Result<Vec<Option<Stamp>>, &'static str> {
    let mut policies = Vec::new();
    let mut remaining = MAX_CONTEXT_BYTES as u64;
    for folder in path
        .ancestors()
        .take_while(|p| p.starts_with(&ctx.workspace_root))
    {
        for name in [
            ".ignore",
            ".gitignore",
            ".git",
            ".git/info",
            ".git/info/exclude",
        ] {
            if Instant::now() >= deadline || ctx.cancel.is_cancelled() {
                return Err(STALE);
            }
            let rule = folder.join(name);
            let meta = match rule.symlink_metadata() {
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    policies.push(None);
                    continue;
                }
                other => other.map_err(|_| FOLDER)?,
            };
            if is_link(&meta) {
                return Err(FOLDER);
            }
            if meta.is_dir() && matches!(name, ".git" | ".git/info") {
                continue;
            }
            if !meta.is_file() {
                return Err(FOLDER);
            }
            let file = stamp(&rule, false).map_err(report)?;
            remaining = remaining.checked_sub(file.length).ok_or(FOLDER)?;
            policies.push(Some(file));
        }
    }
    Ok(policies)
}

/// The ignore walker suppresses entries before yielding them. Count the
/// raw names first, including ignored and hidden ones, and bound siblings
/// on ancestor levels too. Do not descend into any sibling folder.
fn raw_entries(
    ctx: &ToolContext,
    path: &Path,
    deadline: Instant,
) -> Result<Vec<std::fs::DirEntry>, &'static str> {
    let mut entries = Vec::new();
    let mut visited = 0;
    for folder in path
        .ancestors()
        .take_while(|p| p.starts_with(&ctx.workspace_root))
    {
        for result in std::fs::read_dir(folder).map_err(|_| FOLDER)? {
            if ctx.cancel.is_cancelled() {
                return Err(DENIED);
            }
            if Instant::now() >= deadline
                || visited >= MAX_SEARCH_CANDIDATES
                || (folder == path && entries.len() >= MAX_SCANNED)
            {
                return Err(TOO_MUCH);
            }
            visited += 1;
            let entry = result.map_err(|_| STALE)?;
            if folder == path {
                entries.push(entry);
            }
        }
    }
    Ok(entries)
}

fn listing(
    ctx: &ToolContext,
    path: &Path,
    opened: &File,
    expected: Stamp,
) -> Result<Snippet, &'static str> {
    let filter = DenyFilter::new(ctx, PermissionAction::Glob).map_err(|_| STALE)?;
    let deadline = Instant::now() + METADATA_CHECK_BUDGET;
    let entries = raw_entries(ctx, path, deadline)?;
    // Keep the no-follow descriptor open across enumeration and reject
    // changes to the named folder before using any of the names.
    verify(path, opened, expected).map_err(report)?;
    let policies = policy_snapshot(ctx, path, deadline)?;
    let mut included = context_children(&ctx.workspace_root, path, deadline, || {
        ctx.cancel.is_cancelled()
    })
    .ok_or(FOLDER)?;
    verify(path, opened, expected).map_err(report)?;
    let mut names = Vec::new();
    let found = !entries.is_empty();
    let mut children = Vec::new();
    for entry in entries {
        if ctx.cancel.is_cancelled() {
            return Err(DENIED);
        }
        if Instant::now() >= deadline {
            return Err(TOO_MUCH);
        }
        if !included.remove(&entry.file_name()) {
            continue;
        }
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
    if !included.is_empty() || policies != policy_snapshot(ctx, path, deadline)? {
        return Err(STALE);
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
    let file = open(&guarded.logical, expected.directory).map_err(report)?;
    verify(&guarded.logical, &file, expected).map_err(report)?;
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
    verify(&guarded.logical, &file, expected).map_err(report)?;
    if !unchanged(ctx, path, &snippet) {
        return Err(STALE);
    }
    Ok(snippet)
}
