//! Desktop API for the shared local Git worktree implementation.

pub use opencode_tui::worktrees::*;

use std::path::Path;

use opencode_tui::runtime::canonicalize_workspace;

/// A remembered checkout is bound to both the project and its directory.
/// HEAD and branch are intentionally absent. Normal commits are not moves.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftCheckout {
    /// Canonical main checkout from Git.
    pub repo_root: String,
    /// Exact checkout root, never a subdirectory.
    pub path: String,
    /// Identity of the main checkout and its Git marker.
    pub project_id: String,
    /// Identity of this checkout and its Git marker.
    pub checkout_id: String,
}

fn changed() -> WorktreeError {
    WorktreeError::GitFailed("The saved checkout is no longer available.".into())
}

fn stamp(path: &Path, directory: bool) -> Result<String, WorktreeError> {
    let meta = path.symlink_metadata().map_err(|_| changed())?;
    if meta.file_type().is_symlink() || !(meta.is_dir() || !directory && meta.is_file()) {
        return Err(changed());
    }
    // Never fall back to mtime: Git writes the directory on normal use.
    // A filesystem without creation times can still be opened explicitly.
    let created = meta
        .created()
        .map_err(|_| changed())?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| changed())?
        .as_nanos();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!("{}:{}:{created}", meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES,
        };
        // A new directory can inherit its predecessor's timestamp on NTFS.
        // Include the volume and file index, and never follow a reparse point.
        let handle = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|_| changed())?;
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: this call borrows a live handle and writable output storage.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(changed());
        }
        // SAFETY: the successful call initialized the record.
        let info = unsafe { info.assume_init() };
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        if index == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != meta.is_dir()
        {
            return Err(changed());
        }
        Ok(format!("{}:{index}:{created}", info.dwVolumeSerialNumber))
    }
    #[cfg(not(any(windows, unix)))]
    {
        Ok(created.to_string())
    }
}

fn identity(path: &str) -> Result<String, WorktreeError> {
    let root = Path::new(path);
    let canonical = canonicalize_workspace(root).map_err(|_| changed())?;
    if root != canonical {
        return Err(changed());
    }
    Ok(format!(
        "{}-{}",
        stamp(root, true)?,
        stamp(&root.join(".git"), false)?
    ))
}

fn active(list: &WorktreeList, path: &str) -> Result<DraftCheckout, WorktreeError> {
    let mut main = list.worktrees.iter().filter(|row| row.is_main);
    let mut current = list.worktrees.iter().filter(|row| row.is_current);
    if !main
        .next()
        .is_some_and(|row| row.path == list.repo_root && !row.prunable)
        || main.next().is_some()
        || !current
            .next()
            .is_some_and(|row| row.path == path && !row.prunable)
        || current.next().is_some()
    {
        return Err(changed());
    }
    let project_id = identity(&list.repo_root)?;
    let checkout_id = if path == list.repo_root {
        project_id.clone()
    } else {
        identity(path)?
    };
    Ok(DraftCheckout {
        repo_root: list.repo_root.clone(),
        path: path.into(),
        project_id,
        checkout_id,
    })
}

pub(crate) fn current_draft_checkout(
    workspace: &Path,
    key: &str,
    data_dir: &Path,
) -> Result<DraftCheckout, WorktreeError> {
    active(&list_worktrees(workspace, data_dir)?, key)
}

/// Only inspect a target qualified by Git in the live source repository.
/// Then ask Git in the target as well, detecting stale registrations and
/// unrelated repositories now occupying the old directory.
pub(crate) fn check_draft_checkout(
    workspace: &Path,
    data_dir: &Path,
    source: &DraftCheckout,
    target: &DraftCheckout,
) -> Result<(), WorktreeError> {
    let list = list_worktrees(workspace, data_dir)?;
    if source.path == target.path
        || source.repo_root != target.repo_root
        || source.project_id != target.project_id
        || active(&list, &source.path)? != *source
        || !list
            .worktrees
            .iter()
            .any(|row| row.path == target.path && !row.is_current && !row.prunable)
        || identity(&target.path)? != target.checkout_id
        || current_draft_checkout(Path::new(&target.path), &target.path, data_dir)? != *target
    {
        return Err(changed());
    }
    Ok(())
}
