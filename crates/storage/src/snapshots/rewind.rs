//! A workspace rewind restores each path's first pre-edit bytes in the
//! discarded span. Git trees are sparse after the initial snapshot, so using
//! one tree for the entire union would discard unrelated, later user edits.

use super::{
    rewind_io::{Directory, Identity},
    run_blocking,
    staging::{self, DiskEntry},
    GitSnapshotManager, Inner, RestoreTarget,
};
use crate::{
    history::{RewindOutcome, RewindReview},
    repository::SqliteRepository,
};
use opencode_core::{normalize_path, SnapshotError};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};
use uuid::Uuid;

fn storage(error: impl std::fmt::Display) -> SnapshotError {
    SnapshotError::Storage(error.to_string())
}
fn io_error(error: io::Error) -> SnapshotError {
    SnapshotError::Io(format!("workspace rewind: {error}"))
}
fn stale() -> io::Error {
    io::Error::other("the workspace changed while preparing this rewind")
}

impl GitSnapshotManager {
    /// Restore the exact reviewed span and prune its database history in one
    /// operation. A failed install or SQLite commit compensates in reverse
    /// order before returning. Existing single-step undo and redo are separate.
    pub async fn rewind(
        &self,
        repo: &SqliteRepository,
        review: RewindReview,
    ) -> Result<RewindOutcome, SnapshotError> {
        let repo = repo.clone();
        let inner = self.inner.clone();
        run_blocking(move || inner.rewind(&repo, review)).await
    }
}

impl Inner {
    fn verify_root(&self) -> io::Result<()> {
        let root = &self.canonical_workspace_root;
        if fs::canonicalize(&self.workspace_root)? != *root
            || Some(Directory::at(root)?.identity()?) != self.rewind_root
        {
            return Err(stale());
        }
        Ok(())
    }

    fn rewind(
        &self,
        repo: &SqliteRepository,
        review: RewindReview,
    ) -> Result<RewindOutcome, SnapshotError> {
        let _guard = self.acquire_lock()?;
        let root = &self.canonical_workspace_root;
        if (review.source.workspace_path != normalize_path(root)
            && review.source.workspace_path != normalize_path(&self.git_work_tree))
            || repo
                .get_session(review.source.id)
                .map_err(storage)?
                .as_ref()
                != Some(&review.source)
        {
            return Err(storage("rewind owner or workspace changed"));
        }
        let db_path = fs::canonicalize(&self.db_path).map_err(io_error)?;
        let connection_path = repo.lock().map_err(storage)?.path().map(PathBuf::from);
        if connection_path
            .as_ref()
            .and_then(|path| fs::canonicalize(path).ok())
            .as_ref()
            != Some(&db_path)
        {
            return Err(storage("rewind database changed"));
        }

        // Resolve *every* record and stage the desired blobs without holding a
        // SQLite writer while Git runs. No project file is changed in this step.
        let mut files = None;
        if !review.records.is_empty() {
            self.verify_root().map_err(io_error)?;
            let targets = self.rewind_targets(&review, &db_path)?;
            if !targets.is_empty() {
                let mut prepared = Batch::new(root).map_err(io_error)?;
                for target in targets {
                    prepared.prepare(self, target)?;
                }
                files = Some(prepared);
            }
        }
        let mut connection = repo.lock().map_err(storage)?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut outcome = review.stage(&transaction).map_err(storage)?;
        let Some(mut files) = files else {
            transaction.commit().map_err(storage)?;
            return Ok(outcome);
        };
        outcome.restored_files = files.swaps.iter().map(|swap| swap.name.clone()).collect();
        self.verify_root().map_err(io_error)?;
        let result = files
            .install()
            .and_then(|()| self.verify_root())
            .map_err(io_error)
            .and_then(|()| transaction.commit().map_err(storage));
        if let Err(error) = result {
            if !files.rollback() {
                return Err(SnapshotError::Io(format!(
                    "{error}. Could not restore every previous file. Recovery files are in {}",
                    files.scratch.display()
                )));
            }
            return Err(error);
        }
        files.committed = true;
        Ok(outcome)
    }

    fn rewind_targets(
        &self,
        review: &RewindReview,
        db_path: &Path,
    ) -> Result<Vec<RestoreTarget>, SnapshotError> {
        let root = &self.canonical_workspace_root;
        let git = fs::canonicalize(&self.git_dir).map_err(io_error)?;
        let mut names = HashSet::new();
        let mut missing = HashMap::new();
        let mut targets = Vec::new();
        for record in &review.records {
            let oid = &record.git_tree_oid;
            if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(SnapshotError::Git("invalid snapshot tree id".into()));
            }
            for target in self.restore_targets(record)? {
                if target.entry.as_ref().is_some_and(|e| !e.regular)
                    || target
                        .path
                        .strip_prefix(root)
                        .ok()
                        .map(normalize_path)
                        .as_deref()
                        != Some(&target.name)
                {
                    return Err(SnapshotError::Other("unsafe rewind target".into()));
                }
                let disk = staging::disk_entry(root, &target.name)?;
                let physical = match disk {
                    DiskEntry::Link => {
                        return Err(SnapshotError::Other("cannot rewind through a link".into()))
                    }
                    DiskEntry::Name(name) => {
                        let path = root.join(&name);
                        if !fs::symlink_metadata(&path).map_err(io_error)?.is_file() {
                            return Err(SnapshotError::Other(
                                "rewind requires a regular file".into(),
                            ));
                        }
                        name
                    }
                    DiskEntry::Missing => {
                        if staging::CHECK_CASE {
                            if let Some(previous) =
                                missing.insert(target.name.to_lowercase(), target.name.clone())
                            {
                                if previous != target.name {
                                    return Err(SnapshotError::Other(
                                        "ambiguous missing rewind targets".into(),
                                    ));
                                }
                            }
                        }
                        let resolved = super::canonicalize_with_missing_tail(&target.path)
                            .map_err(io_error)?;
                        let name = resolved.strip_prefix(root).map_err(|_| io_error(stale()))?;
                        normalize_path(name)
                    }
                };
                // Check physical spellings too, including aliases of a checkout's
                // internal SQLite files when the data directory is in the workspace.
                let path = root.join(&physical);
                if path.starts_with(&git)
                    || ["", "-wal", "-shm", "-journal"].iter().any(|suffix| {
                        let mut protected = db_path.as_os_str().to_owned();
                        protected.push(suffix);
                        path.as_os_str() == protected
                            || (staging::CHECK_CASE
                                && path.as_os_str().eq_ignore_ascii_case(&protected))
                    })
                {
                    return Err(SnapshotError::Other(
                        "cannot rewind application storage".into(),
                    ));
                }
                if names.insert(physical) {
                    targets.push(target);
                }
            }
        }
        for name in &names {
            if name
                .match_indices('/')
                .any(|(end, _)| names.contains(&name[..end]))
            {
                return Err(SnapshotError::Other(
                    "conflicting file and directory rewind targets".into(),
                ));
            }
        }
        Ok(targets)
    }
}

#[derive(PartialEq, Eq)]
struct Stamp {
    id: Identity,
    len: u64,
    modified: SystemTime,
    permissions: fs::Permissions,
}

fn stamp(dir: &Directory, name: &str) -> io::Result<Stamp> {
    let file = dir.file(name, false)?;
    let meta = file.metadata()?;
    if !meta.is_file() || (cfg!(windows) && meta.permissions().readonly()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Stamp {
        id: Identity::of(&file)?,
        len: meta.len(),
        modified: meta.modified()?,
        permissions: meta.permissions(),
    })
}

fn parent(path: &Path) -> io::Result<(Directory, &str)> {
    let leaf = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    Ok((
        Directory::at(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?,
        leaf,
    ))
}

struct Swap {
    name: String,
    path: PathBuf,
    before: Option<Stamp>,
    after: Option<Stamp>,
    saved: String,
    proposed: String,
    removed: bool,
    installed: bool,
}

impl Swap {
    fn install(
        &mut self,
        root: &Path,
        stash: &Directory,
        created: &mut Vec<(PathBuf, Identity)>,
    ) -> io::Result<()> {
        if self.before.is_none() && self.after.is_none() {
            if fs::symlink_metadata(&self.path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                return Ok(());
            }
            return Err(stale());
        }
        if self.before.is_none() {
            let mut parents = Vec::new();
            for ancestor in self.path.ancestors().skip(1) {
                match fs::symlink_metadata(ancestor) {
                    Ok(_) => break,
                    Err(e)
                        if e.kind() == io::ErrorKind::NotFound
                            && ancestor != root
                            && ancestor.starts_with(root) =>
                    {
                        parents.push(ancestor)
                    }
                    Err(e) => return Err(e),
                }
            }
            for path in parents.into_iter().rev() {
                let (folder, leaf) = parent(path)?;
                folder.mkdir(leaf)?;
                created.push((path.to_owned(), Directory::at(path)?.identity()?));
            }
        }
        let (dir, leaf) = parent(&self.path)?;
        if let Some(before) = &self.before {
            if &stamp(&dir, leaf)? != before {
                return Err(stale());
            }
            dir.move_new(leaf, stash, &self.saved)?;
            self.removed = true;
            // An external writer could have swapped the leaf immediately
            // before the move. Preserve the actual moved item on rollback.
            if &stamp(stash, &self.saved)? != before {
                return Err(stale());
            }
        }
        if let Some(after) = &self.after {
            if &stamp(stash, &self.proposed)? != after {
                return Err(stale());
            }
            stash.move_new(&self.proposed, &dir, leaf)?;
            self.installed = true;
        }
        Ok(())
    }

    fn rollback(&mut self, stash: &Directory) -> io::Result<()> {
        if !self.removed && !self.installed {
            return Ok(());
        }
        let (dir, leaf) = parent(&self.path)?;
        if self.installed {
            if Some(&stamp(&dir, leaf)?) != self.after.as_ref() {
                return Err(stale());
            }
            dir.move_new(leaf, stash, &self.proposed)?;
            if Some(&stamp(stash, &self.proposed)?) != self.after.as_ref() {
                stash.move_new(&self.proposed, &dir, leaf)?;
                return Err(stale());
            }
            self.installed = false;
        }
        if self.removed {
            stash.move_new(&self.saved, &dir, leaf)?;
            self.removed = false;
        }
        Ok(())
    }
}

// Keep the exact original files on the same volume. Each move is exclusive,
// so a concurrent edit can block installation or recovery but is never
// overwritten. Originals remain available until the SQLite commit succeeds.
struct Batch {
    root: PathBuf,
    scratch: PathBuf,
    stash: Option<Directory>,
    swaps: Vec<Swap>,
    created: Vec<(PathBuf, Identity)>,
    committed: bool,
    recovery_failed: bool,
}

impl Batch {
    fn new(root: &Path) -> io::Result<Self> {
        let name = format!(".truongcode-rewind-{}", Uuid::new_v4());
        let scratch = root.join(&name);
        let folder = Directory::at(root)?;
        folder.mkdir(&name)?;
        let stash = match Directory::at(&scratch) {
            Ok(dir) => dir,
            Err(error) => {
                let _ = folder.remove(&name, true);
                return Err(error);
            }
        };
        Ok(Self {
            root: root.to_owned(),
            scratch,
            stash: Some(stash),
            swaps: vec![],
            created: vec![],
            committed: false,
            recovery_failed: false,
        })
    }

    fn prepare(&mut self, inner: &Inner, target: RestoreTarget) -> Result<(), SnapshotError> {
        let slot = self.swaps.len();
        self.swaps.push(Swap {
            name: target.name,
            path: target.path,
            before: None,
            after: None,
            proposed: format!("new-{slot}"),
            saved: format!("old-{slot}"),
            removed: false,
            installed: false,
        });
        let swap = &mut self.swaps[slot];
        let stash = self.stash.as_ref().ok_or_else(|| io_error(stale()))?;
        if !matches!(
            staging::disk_entry(&self.root, &swap.name)?,
            DiskEntry::Missing
        ) {
            let (folder, leaf) = parent(&swap.path).map_err(io_error)?;
            let before = stamp(&folder, leaf).map_err(io_error)?;
            swap.before = Some(before);
        }
        if let Some(entry) = target.entry {
            let file = stash.file(&swap.proposed, true).map_err(io_error)?;
            inner.git_output(&["cat-file", "blob", &entry.oid], Some(&[]), Some(&file))?;
            let live = swap
                .before
                .as_ref()
                .map(|before| before.permissions.clone());
            entry.restore_permissions(&file, live).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
            drop(file);
            swap.after = Some(stamp(stash, &swap.proposed).map_err(io_error)?);
        }
        Ok(())
    }

    fn install(&mut self) -> io::Result<()> {
        let stash = self.stash.as_ref().ok_or_else(stale)?;
        for swap in &mut self.swaps {
            swap.install(&self.root, stash, &mut self.created)?;
        }
        // Revalidate installed items before committing the transcript.
        for swap in &self.swaps {
            if let Some(after) = &swap.after {
                let (dir, leaf) = parent(&swap.path)?;
                if &stamp(&dir, leaf)? != after {
                    return Err(stale());
                }
            } else if !fs::symlink_metadata(&swap.path)
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
            {
                return Err(stale());
            }
        }
        Ok(())
    }

    fn rollback(&mut self) -> bool {
        let Some(stash) = &self.stash else {
            return false;
        };
        let mut ok = true;
        for swap in self.swaps.iter_mut().rev() {
            ok &= swap.rollback(stash).is_ok();
        }
        for (path, id) in self.created.iter().rev() {
            if Directory::at(path).and_then(|dir| dir.identity()).ok() != Some(*id) {
                ok = false;
                continue;
            }
            ok &= parent(path)
                .and_then(|(dir, name)| dir.remove(name, true))
                .is_ok();
        }
        self.recovery_failed = !ok;
        ok
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        // Never discard originals on an incomplete rollback, including
        // unwinding. Remove only our own entries, never recurse into a tree.
        if self.recovery_failed
            || (!self.committed && self.swaps.iter().any(|swap| swap.removed || swap.installed))
        {
            return;
        }
        let Some(stash) = self.stash.take() else {
            return;
        };
        for swap in &self.swaps {
            let _ = stash.remove(&swap.proposed, false);
            let _ = stash.remove(&swap.saved, false);
        }
        let identity = stash.identity().ok();
        drop(stash);
        if identity.is_none()
            || Directory::at(&self.scratch)
                .and_then(|dir| dir.identity())
                .ok()
                != identity
        {
            return;
        }
        if let Ok((dir, leaf)) = parent(&self.scratch) {
            let _ = dir.remove(leaf, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_replacement_rolls_back_prior_moves_and_never_overwrites_an_external_file() {
        for conflict in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let root = fs::canonicalize(temp.path()).unwrap();
            let manager =
                GitSnapshotManager::new(root.clone(), root.join("state"), root.join("db")).unwrap();
            let mut files = Batch::new(&root).unwrap();
            let rescue = files.scratch.clone();
            for name in ["first", "second"] {
                let path = root.join(name);
                fs::write(&path, format!("original {name}")).unwrap();
                files
                    .prepare(
                        &manager.inner,
                        RestoreTarget {
                            name: name.into(),
                            path,
                            entry: None,
                        },
                    )
                    .unwrap();
            }
            fs::rename(root.join("second"), root.join("kept")).unwrap();
            fs::write(root.join("second"), "external replacement").unwrap();
            assert!(files.install().is_err());
            assert!(!root.join("first").exists());
            if conflict {
                fs::write(root.join("first"), "new external change").unwrap();
            }
            assert_eq!(files.rollback(), !conflict);
            drop(files);
            let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
            assert_eq!(read("second"), "external replacement");
            assert_eq!(read("kept"), "original second");
            if conflict {
                assert_eq!(read("first"), "new external change");
                assert_eq!(
                    fs::read_to_string(rescue.join("old-0")).unwrap(),
                    "original first"
                );
            } else {
                assert_eq!(read("first"), "original first");
                assert!(!rescue.exists());
            }
        }
    }
}
