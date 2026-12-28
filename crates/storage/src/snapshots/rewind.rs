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
    sync::Arc,
    time::SystemTime,
};
use uuid::Uuid;

mod blocked;
mod undo;
pub(super) use blocked::{nearest, Anchor};
pub use undo::{turn_undo_too_large, TurnRedo};

fn review_limit() -> SnapshotError {
    storage("rewind exceeds the file review limit")
}

fn storage(error: impl std::fmt::Display) -> SnapshotError {
    SnapshotError::Storage(error.to_string())
}
fn io_error(error: io::Error) -> SnapshotError {
    SnapshotError::Io(format!("workspace rewind: {error}"))
}
fn stale() -> io::Error {
    io::Error::other("the workspace changed while preparing this rewind")
}

/// The visible effect of restoring a particular reviewed path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RewindAction {
    /// Replace the current file with the earlier bytes.
    Restore,
    /// Restore a previously deleted file.
    Recreate,
    /// Remove a file first created in the discarded span.
    Remove,
    /// The intended absent state already holds.
    AlreadyAbsent,
}

/// A read-only preview. Holds target identities, fingerprints and snapshot
/// metadata, never file contents. Obtain another if the session or files change.
#[derive(PartialEq)]
pub struct RewindPreview {
    review: RewindReview,
    files: Vec<ReviewedFile>,
    keep_files: bool,
}

impl RewindPreview {
    /// A reversible turn undo that leaves the workspace alone. This choice
    /// never resolves recorded paths or reads file contents, even for redo.
    /// It cannot be used for a permanent rewind. The normal session, checkout,
    /// database, policy and bounded recovery checks still apply at commit.
    pub fn messages_only(review: RewindReview) -> Self {
        Self {
            review,
            files: Vec::new(),
            keep_files: true,
        }
    }

    /// Explicit scope, distinct from a file review with no affected paths.
    pub fn keeps_files(&self) -> bool {
        self.keep_files
    }

    /// Exact transcript review used for the displayed scope.
    pub fn review(&self) -> &RewindReview {
        &self.review
    }

    /// Distinct affected paths in first-touch order.
    pub fn files(&self) -> impl ExactSizeIterator<Item = (&str, RewindAction)> {
        self.files.iter().map(|file| {
            let action = match (file.before.is_some(), file.blob.is_some()) {
                (true, true) => RewindAction::Restore,
                (false, true) => RewindAction::Recreate,
                (true, false) => RewindAction::Remove,
                (false, false) => RewindAction::AlreadyAbsent,
            };
            (file.name.as_str(), action)
        })
    }
}

#[derive(PartialEq)]
struct ReviewedFile {
    name: String,
    blob: Option<String>,
    parent: Anchor,
    before: Option<Stamp>,
    content: Option<blake3::Hash>,
}

fn content(dir: &Directory, leaf: &str, len: u64) -> io::Result<blake3::Hash> {
    use std::io::Read;
    let mut hasher = blake3::Hasher::new();
    let mut input = dir.file(leaf, false)?.take(len.saturating_add(1));
    if io::copy(&mut input, &mut hasher)? != len {
        return Err(stale());
    }
    Ok(hasher.finalize())
}

impl ReviewedFile {
    fn read(
        root: &Path,
        target: RestoreTarget,
        remaining: &mut u64,
    ) -> Result<Self, SnapshotError> {
        let (before, digest) = match target.entry_on_disk(root)? {
            DiskEntry::Missing => (None, None),
            DiskEntry::Link => return Err(io_error(stale())),
            DiskEntry::Name(_) => {
                let (dir, leaf) = parent(&target.path).map_err(io_error)?;
                let before = stamp(&dir, leaf).map_err(io_error)?;
                *remaining = remaining.checked_sub(before.len).ok_or_else(review_limit)?;
                let digest = content(&dir, leaf, before.len).map_err(io_error)?;
                if before != stamp(&dir, leaf).map_err(io_error)? {
                    return Err(io_error(stale()));
                }
                (Some(before), Some(digest))
            }
        };
        Ok(Self {
            name: target.name,
            blob: target.entry.map(|entry| entry.oid),
            parent: target.parent,
            before,
            content: digest,
        })
    }
}

impl GitSnapshotManager {
    /// Inspect the checked paths without writing files or changing a session.
    /// The caller must authorize [`RewindReview::recorded_paths`] first.
    pub async fn preview_rewind(
        &self,
        repo: &SqliteRepository,
        review: RewindReview,
    ) -> Result<RewindPreview, SnapshotError> {
        let inner = self.inner.clone();
        let repo = repo.clone();
        run_blocking(move || {
            let _guard = inner.acquire_lock()?;
            let mut remaining = 64 * 1024 * 1024;
            let files = inner
                .checked_targets(&repo, &review)?
                .into_iter()
                .map(|target| {
                    ReviewedFile::read(&inner.canonical_workspace_root, target, &mut remaining)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(RewindPreview {
                review,
                files,
                keep_files: false,
            })
        })
        .await
    }

    /// Apply only the file versions in the explicit review. Re-check all
    /// session and snapshot invariants under the same transaction as rewind.
    /// The final policy check runs under the SQLite writer and snapshot locks.
    /// It must not access storage again or wait on a foreground host lock.
    pub async fn confirm_rewind(
        &self,
        repo: &SqliteRepository,
        preview: Arc<RewindPreview>,
        still_allowed: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<RewindOutcome, SnapshotError> {
        if preview.keeps_files() {
            return Err(storage("message-only undo requires a redo point"));
        }
        let repo = repo.clone();
        let inner = self.inner.clone();
        run_blocking(move || {
            inner.rewind(&repo, &preview.review, Some(&preview.files), still_allowed)
        })
        .await
    }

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
        run_blocking(move || inner.rewind(&repo, &review, None, || true)).await
    }
}

impl Inner {
    pub(super) fn verify_root(&self) -> io::Result<()> {
        let root = &self.canonical_workspace_root;
        if fs::canonicalize(&self.workspace_root)? != *root
            || Some(Directory::at(root)?.identity()?) != self.rewind_root
        {
            return Err(stale());
        }
        Ok(())
    }

    /// Ordinary snapshot undo and redo restore the entire recorded set.
    /// Stage all blobs before moving any live file and use the same
    /// compensating swaps as a transcript rewind, without modifying SQLite.
    pub(super) fn restore_batch(&self, targets: Vec<RestoreTarget>) -> Result<(), SnapshotError> {
        self.restore_batch_checked(targets, |install| install())
    }

    pub(super) fn restore_batch_checked(
        &self,
        targets: Vec<RestoreTarget>,
        authorize: impl FnOnce(&mut super::Install<'_>) -> Result<(), SnapshotError>,
    ) -> Result<(), SnapshotError> {
        if targets.is_empty() {
            return authorize(&mut || Ok(()));
        }
        self.verify_root().map_err(io_error)?;
        let root = &self.canonical_workspace_root;
        let git = fs::canonicalize(&self.git_dir).map_err(io_error)?;
        let database = super::canonicalize_with_missing_tail(&self.db_path).map_err(io_error)?;
        let mut files = Batch::new(root).map_err(io_error)?;
        let mut seen = HashMap::new();
        for target in targets {
            target.check_blocker(root, &git, &database)?;
            let name = match target.entry_on_disk(root)? {
                DiskEntry::Name(name) => name,
                DiskEntry::Link | DiskEntry::Missing => target.name.clone(),
            };
            if storage_path(&root.join(&name), &git, &database) {
                return Err(SnapshotError::Other(
                    "cannot restore application storage".into(),
                ));
            }
            let oid = target.entry.as_ref().map(|e| e.oid.clone());
            if let Some(prior) = seen.insert(name, oid.clone()) {
                if prior != oid {
                    return Err(SnapshotError::Other("conflicting snapshot targets".into()));
                }
                continue;
            }
            files.prepare_item(self, target, Leaf::ReplaceLink)?;
        }
        self.verify_root().map_err(io_error)?;
        if let Err(error) = authorize(&mut || {
            files
                .install()
                .and_then(|_| self.verify_root())
                .map_err(io_error)
        }) {
            return Err(files.compensate(error));
        }
        files.committed = true;
        Ok(())
    }

    fn checked_owner(
        &self,
        repo: &SqliteRepository,
        review: &RewindReview,
    ) -> Result<PathBuf, SnapshotError> {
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
        Ok(db_path)
    }

    fn checked_targets(
        &self,
        repo: &SqliteRepository,
        review: &RewindReview,
    ) -> Result<Vec<RestoreTarget>, SnapshotError> {
        let db_path = self.checked_owner(repo, review)?;
        if review.records.is_empty() {
            return Ok(Vec::new());
        }
        self.verify_root().map_err(io_error)?;
        self.rewind_targets(review, &db_path)
    }

    fn prepare_rewind(
        &self,
        repo: &SqliteRepository,
        review: &RewindReview,
        expected: Option<&[ReviewedFile]>,
        check_size: impl FnOnce(&Inner) -> Result<(), SnapshotError>,
    ) -> Result<Option<Batch>, SnapshotError> {
        // Resolve every record and stage the desired blobs without holding
        // a SQLite writer while Git runs. Project files remain unchanged.
        let targets = self.checked_targets(repo, review)?;
        if expected.is_some_and(|files| files.len() != targets.len()) {
            return Err(io_error(stale()));
        }
        if expected.is_some_and(|files| {
            files.iter().zip(&targets).any(|(file, target)| {
                file.name != target.name
                    || file.blob.as_deref() != target.entry.as_ref().map(|entry| entry.oid.as_str())
            })
        }) {
            return Err(io_error(stale()));
        }
        // Only the reviewed owner may inspect sizes in this hidden repository.
        check_size(self)?;
        let mut files = None;
        if !targets.is_empty() {
            let mut prepared = Batch::new(&self.canonical_workspace_root).map_err(io_error)?;
            for (index, target) in targets.into_iter().enumerate() {
                let checked = expected.map(|files| &files[index]);
                prepared.prepare(self, target)?;
                if let Some(file) = checked {
                    let swap = &mut prepared.swaps[index];
                    if swap.before != file.before || swap.reviewed_parent != file.parent {
                        return Err(io_error(stale()));
                    }
                    swap.reviewed_content = file.content;
                }
            }
            files = Some(prepared);
        }
        Ok(files)
    }

    fn rewind(
        &self,
        repo: &SqliteRepository,
        review: &RewindReview,
        expected: Option<&[ReviewedFile]>,
        still_allowed: impl FnOnce() -> bool,
    ) -> Result<RewindOutcome, SnapshotError> {
        let _guard = self.acquire_lock()?;
        let files = self.prepare_rewind(repo, review, expected, |_| Ok(()))?;
        let mut connection = repo.lock().map_err(storage)?;
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut outcome = review.stage(&transaction).map_err(storage)?;
        if let Some(files) = &files {
            outcome.restored_files = files.swaps.iter().map(|swap| swap.name.clone()).collect();
        }
        self.commit_files(transaction, files, still_allowed, |_| Ok(outcome))
    }

    // Keep every original leaf available until both the install and
    // the optional in-memory receipt have succeeded and SQLite commits.
    fn commit_files<T>(
        &self,
        transaction: rusqlite::Transaction<'_>,
        files: Option<Batch>,
        still_allowed: impl FnOnce() -> bool,
        installed: impl FnOnce(Option<&Batch>) -> Result<T, SnapshotError>,
    ) -> Result<T, SnapshotError> {
        let Some(mut files) = files else {
            if !still_allowed() {
                return Err(io_error(stale()));
            }
            let value = installed(None)?;
            transaction.commit().map_err(storage)?;
            return Ok(value);
        };
        self.verify_root().map_err(io_error)?;
        for swap in &files.swaps {
            if nearest(&files.root, &swap.path).map_err(io_error)? != swap.reviewed_parent {
                return Err(io_error(stale()));
            }
        }
        if !still_allowed() {
            return Err(io_error(stale()));
        }
        let result = files
            .install()
            .and_then(|()| self.verify_root())
            .map_err(io_error)
            .and_then(|()| installed(Some(&files)))
            .and_then(|value| transaction.commit().map(|()| value).map_err(storage));
        match result {
            Err(error) => Err(files.compensate(error)),
            Ok(value) => {
                files.committed = true;
                Ok(value)
            }
        }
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
            // No paths were approved for an empty record. Do not inspect
            // its tree or issue any command on its behalf.
            if record.files.is_empty() {
                continue;
            }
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
                target.check_blocker(root, &git, db_path)?;
                let disk = target.entry_on_disk(root)?;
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
                if storage_path(&path, &git, db_path) {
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

fn storage_path(path: &Path, git: &Path, db_path: &Path) -> bool {
    path.starts_with(git)
        || ["", "-wal", "-shm", "-journal"].iter().any(|suffix| {
            let mut protected = db_path.as_os_str().to_owned();
            protected.push(suffix);
            path.as_os_str() == protected
                || (staging::CHECK_CASE && path.as_os_str().eq_ignore_ascii_case(&protected))
        })
}

#[derive(Clone, PartialEq, Eq)]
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

enum Leaf {
    RegularOnly,
    ReplaceLink,
}

struct Swap {
    name: String,
    // Only ordinary snapshot restore can replace a leaf symlink. Never
    // read its target or use its permissions for the incoming regular file.
    link: Option<Identity>,
    path: PathBuf,
    before: Option<Stamp>,
    after: Option<Stamp>,
    reviewed_content: Option<blake3::Hash>,
    reviewed_parent: Anchor,
    installed_parent: Option<Identity>,
    saved: String,
    proposed: String,
    removed: bool,
    installed: bool,
}

impl Swap {
    // Each open parent is either the approved ancestor or one created by
    // this batch. Never install or roll back into a replacement directory.
    fn check_parent(
        &self,
        dir: &Directory,
        child: &Path,
        created: &[(PathBuf, Identity)],
    ) -> io::Result<()> {
        let Anchor::Directory {
            missing,
            id: reviewed,
        } = self.reviewed_parent
        else {
            return Err(stale());
        };
        let ancestor = self.path.ancestors().nth(missing + 1).ok_or_else(stale)?;
        let parent = child.parent().ok_or_else(stale)?;
        let expected = if parent == ancestor {
            reviewed
        } else {
            created
                .iter()
                .find_map(|(path, id)| (path == parent).then_some(*id))
                .ok_or_else(stale)?
        };
        if dir.identity()? != expected {
            return Err(stale());
        }
        Ok(())
    }

    fn verify_existing(&self, dir: &Directory, name: &str) -> io::Result<()> {
        if let Some(expected) = self.link {
            if dir.link_identity(name)? != expected {
                return Err(stale());
            }
        } else {
            let before = self.before.as_ref().ok_or_else(stale)?;
            if &stamp(dir, name)? != before
                || self
                    .reviewed_content
                    .is_some_and(|expected| content(dir, name, before.len).ok() != Some(expected))
            {
                return Err(stale());
            }
        }
        Ok(())
    }

    fn install(
        &mut self,
        root: &Path,
        stash: &Directory,
        created: &mut Vec<(PathBuf, Identity)>,
    ) -> io::Result<()> {
        let vacant = self.before.is_none() && self.link.is_none();
        if vacant && self.after.is_none() {
            return self.verify_absence(root);
        }
        if vacant {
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
                self.check_parent(&folder, path, created)?;
                folder.mkdir(leaf)?;
                created.push((path.to_owned(), Directory::at(path)?.identity()?));
            }
        }
        let (dir, leaf) = parent(&self.path)?;
        self.check_parent(&dir, &self.path, created)?;
        self.installed_parent = Some(dir.identity()?);
        if !vacant {
            self.verify_existing(&dir, leaf)?;
            dir.move_new(leaf, stash, &self.saved)?;
            self.removed = true;
            // Validate the actual moved item too. A concurrent leaf swap
            // must preserve its replacement on rollback.
            self.verify_existing(stash, &self.saved)?;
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
        if self.installed_parent != Some(dir.identity()?) {
            return Err(stale());
        }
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

    fn compensate(&mut self, error: SnapshotError) -> SnapshotError {
        if self.rollback() {
            error
        } else {
            SnapshotError::Io(format!(
                "{error}. Could not restore every previous file. Recovery files are in {}",
                self.scratch.display()
            ))
        }
    }

    fn prepare(&mut self, inner: &Inner, target: RestoreTarget) -> Result<(), SnapshotError> {
        self.prepare_item(inner, target, Leaf::RegularOnly)
    }

    fn prepare_item(
        &mut self,
        inner: &Inner,
        target: RestoreTarget,
        policy: Leaf,
    ) -> Result<(), SnapshotError> {
        let disk = target.entry_on_disk(&self.root)?;
        let slot = self.swaps.len();
        self.swaps.push(Swap {
            name: target.name,
            path: target.path,
            before: None,
            link: None,
            after: None,
            reviewed_content: None,
            reviewed_parent: target.parent,
            installed_parent: None,
            proposed: format!("new-{slot}"),
            saved: format!("old-{slot}"),
            removed: false,
            installed: false,
        });
        let swap = &mut self.swaps[slot];
        let stash = self.stash.as_ref().ok_or_else(|| io_error(stale()))?;
        match disk {
            DiskEntry::Missing => {}
            DiskEntry::Link => {
                if matches!(policy, Leaf::RegularOnly) {
                    return Err(io_error(stale()));
                }
                let (folder, leaf) = parent(&swap.path).map_err(io_error)?;
                swap.link = Some(folder.link_identity(leaf).map_err(io_error)?);
            }
            DiskEntry::Name(_) => {
                let (folder, leaf) = parent(&swap.path).map_err(io_error)?;
                swap.before = Some(stamp(&folder, leaf).map_err(io_error)?);
            }
        }
        if let Some(entry) = target.entry {
            let file = stash.file(&swap.proposed, true).map_err(io_error)?;
            inner.git_output(
                &["cat-file", "blob", &entry.oid],
                Some(&[]),
                Some(&file),
                None,
            )?;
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
            if let Some(id) = swap.installed_parent {
                if parent(&swap.path)?.0.identity()? != id {
                    return Err(stale());
                }
            }
            if let Some(after) = &swap.after {
                let (dir, leaf) = parent(&swap.path)?;
                if &stamp(&dir, leaf)? != after {
                    return Err(stale());
                }
            } else {
                swap.verify_absence(&self.root)?;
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

    #[cfg(unix)]
    #[test]
    fn undo_rollback_returns_the_original_link_without_opening_its_referent() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("not-created");
        let link = root.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        fs::write(root.join("last"), b"before").unwrap();
        let manager =
            GitSnapshotManager::new(root.clone(), root.join("state"), root.join("db")).unwrap();
        let mut batch = Batch::new(&root).unwrap();
        let stash = batch.scratch.clone();
        for name in ["link", "last"] {
            batch
                .prepare_item(
                    &manager.inner,
                    RestoreTarget {
                        name: name.into(),
                        parent: nearest(&root, &root.join(name)).unwrap(),
                        path: root.join(name),
                        entry: None,
                    },
                    Leaf::ReplaceLink,
                )
                .unwrap();
        }
        fs::rename(root.join("last"), root.join("moved")).unwrap();
        fs::write(root.join("last"), b"concurrent").unwrap();
        let problem = batch.install().unwrap_err();
        assert!(link.symlink_metadata().is_err());
        let result = batch.compensate(io_error(problem));
        assert!(!result.to_string().contains("Recovery files"));
        drop(batch);
        assert_eq!(fs::read_link(&link).unwrap(), target);
        assert!(!target.exists());
        assert_eq!(fs::read(root.join("last")).unwrap(), b"concurrent");
        assert!(!stash.exists());
    }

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
                            parent: nearest(&root, &path).unwrap(),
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
