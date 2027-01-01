//! Reconfirm the exact preview before the first mutation, then use the same
//! opened handle to verify and update each item. Keep rollback in this same
//! blocking task, even if the caller stops awaiting it.
use super::{
    absent, changed, checked_root, display_path, identity, Access, Entry, GuardedPath, Original,
    ToolContext, ToolError, Version, FILE_LIMIT, PATCH_LIMIT,
};
use std::fs::Permissions;
use std::io::{self, Seek, Write};
use std::path::Path;

pub(crate) struct Change {
    pub(crate) target: GuardedPath,
    pub(crate) before: Option<Original>,
    pub(crate) after: Option<String>,
    pub(crate) mode: Option<Permissions>,
}

impl Change {
    fn version(&self) -> Option<Version> {
        self.before.as_ref().map(|original| original.version)
    }

    pub(crate) fn unchanged(&self) -> bool {
        self.before
            .as_ref()
            .map(|original| original.bytes.as_slice())
            == self.after.as_ref().map(|s| s.as_bytes())
    }

    fn validate(&self, ctx: &ToolContext) -> Result<(), ToolError> {
        let root = checked_root(ctx, &self.target)?;
        let opened = Entry::resolve(&root, &self.target.canonical, false)
            .and_then(|entry| entry.file(Access::Read));
        let result = match (self.version(), opened) {
            (None, Err(error)) if absent(&error) => Ok(()),
            (Some(expected), Ok((mut file, id))) => expected.check(&mut file, id),
            (_, Err(error)) if !absent(&error) => Err(error),
            _ => Err(changed()),
        };
        result.map_err(|e| failure(ctx, &self.target, e))
    }
}

fn failure(ctx: &ToolContext, target: &GuardedPath, error: io::Error) -> ToolError {
    let path = display_path(ctx, &target.logical);
    match error.kind() {
        io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound => ToolError::StaleFile(format!(
            "{path} changed during the operation; re-read it before writing"
        )),
        _ => ToolError::Io(format!("could not update {path}: {error}")),
    }
}

#[derive(Clone, Copy)]
enum Applied {
    Removed,
    Written(Version),
}

/// Store the exact successfully written prefix on short writes. Restoration
/// is subject to the same identity, mode and content checks as the edit.
fn replace(
    root: &Path,
    path: &Path,
    expected: Option<Version>,
    output: Option<&[u8]>,
    mode: Option<&Permissions>,
    receipt: &mut Option<Applied>,
) -> io::Result<()> {
    let create = expected.is_none();
    let entry = Entry::resolve(root, path, create)?;
    let Some(bytes) = output else {
        let expected = expected.ok_or_else(changed)?;
        let (mut file, id) = entry.file(Access::Remove)?;
        expected.check(&mut file, id)?;
        entry.parent.remove(entry.name, &file)?;
        *receipt = Some(Applied::Removed);
        return Ok(());
    };
    let (mut file, id) = if let Some(expected) = expected {
        let (mut file, id) = entry.file(Access::Edit)?;
        expected.check(&mut file, id)?;
        file.rewind()?;
        file.set_len(0)?;
        (file, id)
    } else {
        entry.file(Access::Create {
            #[cfg(unix)]
            private: mode.is_some(),
        })?
    };
    let mut written = 0;
    let result = (|| {
        while written < bytes.len() {
            match file.write(&bytes[written..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => written += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        file.flush()?;
        if let Some(permissions) = mode {
            file.set_permissions(permissions.clone())?;
        }
        Ok(())
    })();
    let mut version = Version::new(id, &bytes[..written]);
    *receipt = Some(Applied::Written(version));
    result?;
    // A successful move may have changed the private creation mode.
    version.id = identity(&file)?;
    *receipt = Some(Applied::Written(version));
    Ok(())
}

fn restore(ctx: &ToolContext, change: &Change, receipt: Applied) -> Result<(), ToolError> {
    // Cancellation cannot bypass recovery. A different logical mapping must
    // still stop us before opening a replacement path.
    let root = checked_root(ctx, &change.target)?;
    undo(&root, change, receipt).map_err(|e| failure(ctx, &change.target, e))
}

fn undo(root: &Path, change: &Change, receipt: Applied) -> io::Result<()> {
    let expected = match receipt {
        Applied::Removed => None,
        Applied::Written(version) => Some(version),
    };
    let before = change.before.as_ref();
    let mode = if expected.is_none() {
        before.map(|b| &b.permissions)
    } else {
        None
    };
    replace(
        root,
        &change.target.canonical,
        expected,
        before.map(|b| b.bytes.as_slice()),
        mode,
        &mut None,
    )
}

fn apply(ctx: &ToolContext, changes: &[Change]) -> Result<(), ToolError> {
    for change in changes {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        change.validate(ctx)?;
    }
    let mut attempted = Vec::new();
    // All writes, including moves, precede deletions. Preserve order within
    // both groups so guards see the same paths as permission previews.
    for change in [false, true].into_iter().flat_map(|delete| {
        changes
            .iter()
            .filter(move |change| change.after.is_none() == delete)
    }) {
        if change.unchanged() {
            continue;
        }
        let mut receipt = None;
        let result = if ctx.cancel.is_cancelled() {
            Err(ToolError::Cancelled)
        } else {
            checked_root(ctx, &change.target).and_then(|root| {
                replace(
                    &root,
                    &change.target.canonical,
                    change.version(),
                    change.after.as_ref().map(|s| s.as_bytes()),
                    change.mode.as_ref(),
                    &mut receipt,
                )
                .map_err(|e| failure(ctx, &change.target, e))
            })
        };
        if let Some(receipt) = receipt {
            attempted.push((change, receipt));
        }
        if let Err(error) = result {
            if attempted.is_empty() {
                return Err(error);
            }
            let failed: Vec<_> = attempted
                .iter()
                .rev()
                .filter_map(|(change, receipt)| {
                    restore(ctx, change, *receipt).err().map(|e| e.to_string())
                })
                .collect();
            if failed.is_empty() && matches!(error, ToolError::Cancelled | ToolError::StaleFile(_))
            {
                return Err(error);
            }
            let mut detail = format!(
                "patch application failed: {error}; restored {} touched path(s) from memory",
                attempted.len() - failed.len()
            );
            if !failed.is_empty() {
                detail.push_str(&format!("; rollback failures: {}", failed.join(", ")));
            }
            return Err(ToolError::Io(detail));
        }
    }
    Ok(())
}

pub(crate) fn check_file_size(length: usize) -> Result<(), ToolError> {
    let mut remaining = FILE_LIMIT;
    check_size(length, &mut remaining)
}

pub(crate) fn check_size(length: usize, remaining: &mut usize) -> Result<(), ToolError> {
    if length > FILE_LIMIT || length > *remaining {
        return Err(ToolError::InvalidInput(format!(
            "text edits are limited to {} MiB per file and {} MiB per patch",
            FILE_LIMIT / (1024 * 1024),
            PATCH_LIMIT / (1024 * 1024)
        )));
    }
    *remaining -= length;
    Ok(())
}

pub(crate) async fn commit(
    ctx: &ToolContext,
    changes: Vec<Change>,
) -> Result<Vec<Change>, ToolError> {
    let mut worker = ctx.clone();
    // A forced drop before the worker starts must leave it unable to write.
    // Only cancel this transaction, never the parent turn on normal return.
    worker.cancel = ctx.cancel.child_token();
    let _stop = worker.cancel.clone().drop_guard();
    opencode_core::agent::spawn_file_commit(move || {
        apply(&worker, &changes)?;
        Ok(changes)
    })
    .await
    .map_err(|e| ToolError::Other(format!("file update task failed: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_io::load;
    use std::fs;

    fn perform(root: &Path, output: Option<&str>) -> (Change, Applied) {
        let path = root.join("example");
        let change = Change {
            target: GuardedPath {
                logical: path.clone(),
                canonical: path.clone(),
            },
            before: load(root, &path, FILE_LIMIT).unwrap(),
            after: output.map(str::to_owned),
            mode: None,
        };
        let mut receipt = None;
        replace(
            root,
            &path,
            change.version(),
            output.map(str::as_bytes),
            None,
            &mut receipt,
        )
        .unwrap();
        (change, receipt.unwrap())
    }

    #[test]
    fn rollback_does_not_overwrite_a_newer_edit_or_remove_a_replacement() {
        for exists in [true, false] {
            for replaced in [true, false] {
                let d = tempfile::tempdir().unwrap();
                let root = d.path().canonicalize().unwrap();
                let path = root.join("example");
                if exists {
                    fs::write(&path, "first").unwrap();
                }
                let (change, receipt) = perform(&root, Some("next"));
                let expected = if replaced {
                    fs::rename(&path, path.with_extension("old")).unwrap();
                    "next"
                } else {
                    "edit"
                };
                fs::write(&path, expected).unwrap();
                assert!(undo(&root, &change, receipt).is_err());
                assert_eq!(fs::read_to_string(path).unwrap(), expected);
            }
        }
    }

    #[test]
    fn rollback_of_deletion_restores_only_to_a_vacant_path_and_keeps_source_mode() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let path = root.join("example");
        fs::write(&path, "tool").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        }
        let before = fs::metadata(&path).unwrap().permissions();
        let (change, receipt) = perform(&root, None);
        assert!(!path.exists());
        fs::write(&path, "someone else").unwrap();
        assert!(undo(&root, &change, receipt).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "someone else");
        fs::remove_file(&path).unwrap();
        undo(&root, &change, receipt).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "tool");
        assert_eq!(fs::metadata(&path).unwrap().permissions(), before);
    }

    #[cfg(unix)]
    #[test]
    fn rollback_does_not_follow_a_substituted_parent() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let parent = root.join("work");
        fs::create_dir(&parent).unwrap();
        fs::write(parent.join("example"), "first").unwrap();
        let (change, receipt) = perform(&parent, Some("next"));
        let external = tempfile::tempdir().unwrap();
        let other = external.path().join("example");
        fs::write(&other, "next").unwrap();
        fs::rename(&parent, root.join("old")).unwrap();
        symlink(external.path(), &parent).unwrap();
        assert!(undo(&root, &change, receipt).is_err());
        assert_eq!(fs::read_to_string(other).unwrap(), "next");
        assert_eq!(
            fs::read_to_string(root.join("old/example")).unwrap(),
            "next"
        );
    }

    #[test]
    fn aggregate_byte_limit_accepts_boundary_and_rejects_one_more_byte() {
        let mut remaining = PATCH_LIMIT;
        assert!(check_size(FILE_LIMIT + 1, &mut remaining).is_err());
        assert_eq!(remaining, PATCH_LIMIT);
        check_size(FILE_LIMIT, &mut remaining).unwrap();
        check_size(FILE_LIMIT, &mut remaining).unwrap();
        assert_eq!(remaining, 0);
        assert!(check_size(1, &mut remaining).is_err());
    }
}
