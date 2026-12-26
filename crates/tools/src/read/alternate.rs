//! A missing leaf can have one visually equivalent spelling on disk, e.g.
//! the narrow no-break space before “PM” in macOS screenshot names. The
//! original approval never grants access to this *different* path.
use super::suggestions::{unchanged, visible, MAX_ENTRIES};
use crate::{
    file_io::{linked, Listing},
    path_guard::{guard_workspace_path, protected_component, GuardedPath},
};
use opencode_core::{normalize_path, PermissionAction, ToolContext};
use std::{
    fs::Metadata,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::SystemTime,
};
use tokio::fs;
use unicode_normalization::UnicodeNormalization;

pub(super) struct Found {
    pub actual: GuardedPath,
    pub relative: String,
    pub metadata: Metadata,
}

// Do not case fold, normalize compatibility characters, or translate any
// punctuation other than the two common typographic apostrophes.
pub(super) fn key(name: &str) -> String {
    name.nfc()
        .map(|c| match c {
            '\u{00a0}' | '\u{202f}' => ' ',
            '\u{2018}' | '\u{2019}' => '\'',
            other => other,
        })
        .collect()
}

fn safe_relative(ctx: &ToolContext, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(&ctx.workspace_root).ok()?;
    for component in relative.iter() {
        let name = component.to_str()?;
        if !visible(name)
            || name.contains(':')
            || protected_component(name)
            || protected_component(&key(name))
        {
            return None;
        }
    }
    let label = normalize_path(relative);
    (label.len() <= 2048).then_some(label)
}

// Capture only metadata, never contents, before asking about the new name.
// The actual read still uses Source's no-follow handle and final verification.
#[derive(PartialEq, Eq)]
struct Stamp {
    size: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn of(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            size: meta.len(),
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

// A new ignore policy, or a replacement while authorization was pending,
// invalidates the choice. Checking metadata avoids reading a policy twice.
#[derive(Default)]
pub(super) struct Policies(Vec<(PathBuf, Option<Stamp>)>);

impl Policies {
    pub(super) fn record(&mut self, path: PathBuf, info: Option<&Metadata>) {
        self.0.push((path, info.map(Stamp::of)));
    }

    async fn current(&self, ctx: &ToolContext) -> Option<()> {
        for (path, previous) in &self.0 {
            if ctx.cancel.is_cancelled() || !unchanged(ctx, path).await {
                return None;
            }
            match (previous, fs::symlink_metadata(path).await) {
                (None, Err(e))
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                (Some(old), Ok(meta))
                    if meta.is_file()
                        && !linked(&meta)
                        && old.modified.is_some()
                        && *old == Stamp::of(&meta) => {}
                _ => return None,
            }
        }
        Some(())
    }
}

// Check every raw name, even links and other entries Listing::entries
// normally omits. Discard the entire scan if the parent changed.
async fn unique(ctx: &ToolContext, actual: &GuardedPath) -> Option<()> {
    let parent = actual.canonical.parent()?.to_owned();
    let expected = actual.logical.file_name()?.to_str()?.to_owned();
    let cancel = ctx.cancel.clone();
    tokio::task::spawn_blocking(move || {
        let listing = Listing::open(&parent).ok()?;
        let wanted = key(&expected);
        let mut found = false;
        for (index, entry) in std::fs::read_dir(&parent).ok()?.enumerate() {
            if index >= MAX_ENTRIES || cancel.is_cancelled() {
                return None;
            }
            let name = entry.ok()?.file_name().into_string().ok()?;
            if key(&name) == wanted {
                if found || name != expected {
                    return None;
                }
                found = true;
            }
        }
        (found && listing.current()).then_some(())
    })
    .await
    .ok()?
}

#[cfg(any(windows, target_os = "macos"))]
fn hidden(meta: &Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        meta.st_flags() & libc::UF_HIDDEN != 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
        };
        meta.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0
    }
}

async fn check(
    ctx: &ToolContext,
    requested: &GuardedPath,
    actual: &GuardedPath,
) -> Option<Metadata> {
    if ctx.cancel.is_cancelled()
        || !unchanged(ctx, &requested.logical).await
        || !unchanged(ctx, &actual.logical).await
        || guard_workspace_path(ctx, requested.logical.to_str()?).ok()? != *requested
        || guard_workspace_path(ctx, actual.logical.to_str()?).ok()? != *actual
        || fs::symlink_metadata(&requested.logical).await.err()?.kind() != ErrorKind::NotFound
    {
        return None;
    }
    let meta = fs::symlink_metadata(&actual.logical).await.ok()?;
    // The workspace can live under a hidden system directory. Check only
    // components below it, including hidden folders with ordinary names.
    #[cfg(any(windows, target_os = "macos"))]
    {
        if hidden(&meta) {
            return None;
        }
        for parent in actual
            .logical
            .ancestors()
            .skip(1)
            .take_while(|p| *p != ctx.workspace_root)
        {
            let dir = fs::symlink_metadata(parent).await.ok()?;
            if !dir.is_dir() || linked(&dir) || hidden(&dir) {
                return None;
            }
        }
    }
    (meta.is_file() && !linked(&meta) && meta.modified().is_ok()).then_some(meta)
}

// Windows creation and modification times can be preserved across a
// replacement. Bind the reviewed regular file to its volume and file ID
// as well, without holding a file open during the approval.
#[cfg(windows)]
async fn native_identity(path: &Path) -> Option<(u64, u64)> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || crate::file_io::metadata_identity(&path))
        .await
        .ok()?
        .ok()
}

pub(super) async fn authorize(
    ctx: &ToolContext,
    requested: &GuardedPath,
    path: &Path,
    policies: &Policies,
) -> Option<Found> {
    safe_relative(ctx, &requested.logical)?;
    let relative = safe_relative(ctx, path)?;
    let actual = guard_workspace_path(ctx, path.to_str()?).ok()?;
    if actual.logical.parent() != requested.logical.parent() || actual.logical != path {
        return None;
    }
    let before = check(ctx, requested, &actual).await?;
    #[cfg(windows)]
    let identity = native_identity(&actual.canonical).await?;
    policies.current(ctx).await?;
    actual
        .check_permission(ctx, PermissionAction::Read)
        .await
        .ok()?;
    policies.current(ctx).await?;
    check(ctx, requested, &actual).await?;
    unique(ctx, &actual).await?;
    let metadata = check(ctx, requested, &actual).await?;
    #[cfg(windows)]
    if native_identity(&actual.canonical).await? != identity {
        return None;
    }
    (Stamp::of(&before) == Stamp::of(&metadata)).then_some(Found {
        actual,
        metadata,
        relative,
    })
}
