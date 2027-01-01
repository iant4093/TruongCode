//! Hidden-directory Git snapshot manager (T1.C2).
//!
//! [`GitSnapshotManager`] implements [`SnapshotManager`] with a private bare
//! Git repository that lives outside the workspace:
//!
//! ```text
//! <state_root>/opencode-rs/snapshots/<workspace-hash>/
//! ```
//!
//! `<workspace-hash>` is the BLAKE3 hex digest of the canonical, `/`-normalized
//! workspace path. Every Git invocation sets `GIT_DIR` to that hidden directory
//! and `GIT_WORK_TREE` to the canonical workspace root, so the workspace's own
//! `.git` is never read, created or modified and plain non-Git directories work.
//!
//! # Approach
//!
//! * [`GitSnapshotManager::snapshot`] initializes the hidden directory with
//!   `git init --bare` when needed, stages the workspace with `git add -A` and
//!   captures the resulting tree with `git write-tree`. The tree object is
//!   content-addressed and holds the current bytes of every non-ignored
//!   workspace file. The returned [`SnapshotRecord`] stores the normalized
//!   workspace-relative `files` passed to `snapshot` (including paths that do
//!   not exist yet, which makes them removable on restore) and is inserted
//!   into the SQLite `snapshots` table at the injected `db_path`. The manager
//!   applies the frozen Phase 0 migrations when the database is fresh, so it
//!   does not depend on the repository layer.
//! * [`GitSnapshotManager::restore`] lists the recorded tree with
//!   `git ls-tree -r -z`, writes the blob bytes for every recorded path that
//!   exists in the tree, and removes recorded paths that are absent from the
//!   tree. Paths not listed in `files` are left alone, and repeating a restore
//!   converges on the same bytes, so restore is idempotent.
//! * [`GitSnapshotManager::latest`] returns the newest row for a session ordered
//!   by `created_at DESC, rowid DESC`.
//!
//! Git invocations and database access are serialized through an internal mutex
//! so concurrent snapshots cannot corrupt the hidden index, and blocking work
//! runs on [`tokio::task::spawn_blocking`].
//!
//! Note: `git add -A` honors the workspace's `.gitignore` files, so ignored
//! files are not captured in the tree. An existing requested file must have
//! an index entry: restore interprets an absent path as a new file to remove.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension};
use uuid::Uuid;

use opencode_core::now_millis;
use opencode_core::path_util::{normalize_lexical, normalize_path};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};

use crate::repository::SqliteRepository;

mod history_state;
mod ignored;
mod inspection;
mod rewind;
pub use rewind::{turn_undo_too_large, RewindAction, RewindPreview, TurnRedo};
mod rewind_io;
pub(crate) mod staging;

/// Columns selected when loading a `snapshots` row, in [`decode_record`] order.
const SNAPSHOT_COLUMNS: &str = "id, session_id, message_id, git_tree_oid, files_json, created_at";

/// Hidden-directory Git snapshot manager.
///
/// Cloning the manager is cheap: all clones share the same hidden repository,
/// database path and serialization lock.
#[derive(Clone)]
pub struct GitSnapshotManager {
    inner: Arc<Inner>,
}

struct Inner {
    /// Workspace root as injected, made absolute and lexically normalized.
    workspace_root: PathBuf,
    /// Canonical workspace root used for containment checks and Git commands.
    canonical_workspace_root: PathBuf,
    /// Directory identity used by checked restores and multi-record rewinds.
    rewind_root: Option<rewind_io::Identity>,
    /// Workspace root handed to Git (`canonical_workspace_root` without a
    /// Windows verbatim `\\?\` prefix, which external Git builds reject).
    git_work_tree: PathBuf,
    /// SQLite database holding snapshot rows.
    db_path: PathBuf,
    /// Pin the native file if it exists. A manager may predate its profile.
    history_file: std::sync::OnceLock<(u64, u64)>,
    profile: Option<history_state::Profile>,
    /// Bare Git directory hidden under the injected state root.
    git_dir: PathBuf,
    /// Serializes Git invocations and database access within this manager.
    git_lock: Mutex<()>,
    /// T58: ephemeral redo-point snapshots captured by the undo/redo history.
    ///
    /// They are real hidden-Git trees (same staging / `write-tree` path as
    /// persisted snapshots) but are deliberately **not** inserted into the
    /// `snapshots` table: a redo point is an in-memory, per-runtime artefact
    /// that must not pollute page history, Review's earliest baseline, rewind
    /// planning or exports. [`GitSnapshotManager::restore`] resolves both
    /// persisted and ephemeral ids.
    ephemeral: Mutex<HashMap<Uuid, SnapshotRecord>>,
}

impl fmt::Debug for GitSnapshotManager {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("GitSnapshotManager")
            .field("workspace_root", &self.inner.canonical_workspace_root)
            .field("db_path", &self.inner.db_path)
            .field("git_dir", &self.inner.git_dir)
            .finish_non_exhaustive()
    }
}

/// One entry of a captured Git tree.
#[derive(Clone)]
struct TreeEntry {
    regular: bool,
    #[cfg(unix)]
    executable: bool,
    kind: String,
    oid: String,
}

impl TreeEntry {
    /// Keep the live user's permissions if the file still exists. For a
    /// deleted file Git only knows about the owner execute bit. Recover it
    /// privately, without guessing the former group/other or special bits.
    fn restore_permissions(
        &self,
        file: &std::fs::File,
        live: Option<std::fs::Permissions>,
    ) -> std::io::Result<()> {
        if let Some(permissions) = live {
            return restore_live_permissions(file, permissions);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if self.executable { 0o700 } else { 0o600 };
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }
}

fn restore_live_permissions(
    file: &std::fs::File,
    permissions: std::fs::Permissions,
) -> std::io::Result<()> {
    // A new inode with different bytes must never inherit special
    // execution privileges from the previous owner or file.
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::PermissionsExt;
        std::fs::Permissions::from_mode(permissions.mode() & 0o777)
    };
    file.set_permissions(permissions)
}

struct RestoreTarget {
    parent: rewind::Anchor,
    name: String,
    path: PathBuf,
    entry: Option<TreeEntry>,
}

fn file_identity(path: &Path) -> Option<(u64, u64)> {
    crate::repository::approvals::readonly::entry(path, false)
        .ok()
        .flatten()
        .map(|(id, _)| id)
}

// A live undo installs staged files only while its owner is still current.
pub(crate) type Install<'a> = dyn FnMut() -> Result<(), SnapshotError> + 'a;

impl GitSnapshotManager {
    /// Create a manager for `workspace_root` using explicit state and database
    /// paths (intended for dependency injection in tests and embedding).
    ///
    /// The hidden Git directory is
    /// `state_root/opencode-rs/snapshots/<blake3-hex-of-canonical-workspace-path>`.
    /// `workspace_root` must exist; it is canonicalized here so that the
    /// workspace hash and all containment checks are stable even when the
    /// supplied path traverses a symlink (for example `/var` on macOS).
    pub fn new(
        workspace_root: PathBuf,
        state_root: PathBuf,
        db_path: PathBuf,
    ) -> Result<Self, SnapshotError> {
        let workspace_root = absolute_lexical(&workspace_root)?;
        let canonical_workspace_root = std::fs::canonicalize(&workspace_root).map_err(|error| {
            SnapshotError::Io(format!(
                "cannot resolve workspace root {}: {error}",
                workspace_root.display()
            ))
        })?;
        if !canonical_workspace_root.is_dir() {
            return Err(SnapshotError::Other(format!(
                "workspace root {} is not a directory",
                canonical_workspace_root.display()
            )));
        }
        let state_root = strip_verbatim_prefix(&absolute_lexical(&state_root)?);
        let db_path = strip_verbatim_prefix(&absolute_lexical(&db_path)?);
        let app_state = state_root.join("opencode-rs");
        let profile =
            history_state::Profile::resolve(&db_path, &app_state, &canonical_workspace_root)?;
        let git_dir = profile
            .as_ref()
            .map_or(app_state.as_path(), history_state::Profile::state)
            .join("snapshots")
            .join(workspace_hash(&canonical_workspace_root));
        let git_work_tree = strip_verbatim_prefix(&canonical_workspace_root);
        let history_file = std::sync::OnceLock::new();
        if let Some(id) = file_identity(&db_path) {
            let _ = history_file.set(id);
        }
        Ok(Self {
            inner: Arc::new(Inner {
                workspace_root,
                rewind_root: rewind_io::Directory::at(&canonical_workspace_root)
                    .and_then(|root| root.identity())
                    .ok(),
                canonical_workspace_root,
                git_work_tree,
                history_file,
                db_path,
                profile,
                git_dir,
                git_lock: Mutex::new(()),
                ephemeral: Mutex::new(HashMap::new()),
            }),
        })
    }

    /// Create a manager whose state root is
    /// `${XDG_STATE_HOME:-$HOME/.local/state}` for the current process.
    pub fn with_default_state_dir(
        workspace_root: PathBuf,
        db_path: PathBuf,
    ) -> Result<Self, SnapshotError> {
        let state_root = default_state_root().ok_or_else(|| {
            SnapshotError::Other(
                "cannot determine the default state directory: set XDG_STATE_HOME or HOME"
                    .to_owned(),
            )
        })?;
        Self::new(workspace_root, state_root, db_path)
    }

    /// Path of the hidden bare Git directory used for snapshots.
    pub fn git_dir(&self) -> &Path {
        &self.inner.git_dir
    }

    /// Prepare private output roots for an admitted named runtime. Read-only
    /// discovery does not call this and never creates missing directories.
    pub fn prepare_history_state(&self) -> Result<(), SnapshotError> {
        if let Some(profile) = &self.inner.profile {
            self.inner.check_profile()?;
            profile.prepare()?;
            self.inner.check_profile()?;
        }
        Ok(())
    }

    /// Named history state containing hidden snapshots and CLI rollback data.
    /// The ordinary manager continues to use the legacy directories.
    pub fn named_state_directory(&self) -> Option<&Path> {
        self.inner
            .profile
            .as_ref()
            .map(history_state::Profile::state)
    }

    /// Check the original state identities without creating or repairing files.
    pub fn verify_history_state(&self) -> Result<(), SnapshotError> {
        self.inner.check_profile()
    }

    /// Canonical workspace root the manager operates on.
    pub fn canonical_workspace_root(&self) -> &Path {
        &self.inner.canonical_workspace_root
    }

    /// SQLite database path holding snapshot rows.
    pub fn db_path(&self) -> &Path {
        &self.inner.db_path
    }

    /// The live history must still point at the manager's original file,
    /// even when a replacement has the same basename and session UUIDs.
    pub(crate) fn history_attached(&self, db: &Connection) -> bool {
        let Some(id) = file_identity(&self.inner.db_path) else {
            return false;
        };
        self.inner.verify_root().is_ok()
            && self.inner.check_profile().is_ok()
            && db.path().and_then(|path| file_identity(Path::new(path))) == Some(id)
            && *self.inner.history_file.get_or_init(|| id) == id
    }

    /// Whether the repository still addresses this manager's original
    /// local database. Rebuilding a runtime cannot silently switch files.
    pub fn history_matches(&self, repository: &crate::repository::SqliteRepository) -> bool {
        repository.lock().is_ok_and(|db| self.history_attached(&db))
    }

    pub(crate) fn owns_history(&self, workspace: &str) -> bool {
        // Older callers stored the injected native path, including macOS
        // temporary-directory aliases and Windows path separators. Accept
        // only spellings of these known roots, never resolve an arbitrary row.
        [
            &self.inner.workspace_root,
            &self.inner.git_work_tree,
            &self.inner.canonical_workspace_root,
        ]
        .into_iter()
        .any(|root| {
            root.to_str() == Some(workspace)
                || (Path::new(workspace) == root && normalize_path(root) == workspace)
        })
    }

    pub(crate) fn holds_point(&self, record: &SnapshotRecord) -> bool {
        self.inner
            .ephemeral
            .lock()
            .is_ok_and(|rows| rows.get(&record.id) == Some(record))
    }

    /// T58: capture the current workspace state as an in-memory (ephemeral)
    /// snapshot for the undo/redo history.
    ///
    /// This is the same hidden-Git capture as [`SnapshotManager::snapshot`]
    /// (same lock, staging and `write-tree` path, never touching the user's
    /// `.git`) but the returned [`SnapshotRecord`] is kept only in memory and
    /// no row is inserted into the `snapshots` table. Restoring it through
    /// [`SnapshotManager::restore`] works exactly like a persisted snapshot.
    /// Redo points are bounded by the history coordinator and forgotten when
    /// consumed, evicted or cleared.
    pub async fn snapshot_ephemeral(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        let manager = self.clone();
        let paths = paths.to_vec();
        run_blocking(move || {
            manager
                .inner
                .ephemeral_blocking(session_id, message_id, &paths)
        })
        .await
    }

    /// Restore exactly this reviewed record without opening SQLite, looking
    /// up the id again or publishing a temporary row. The caller must verify
    /// the current workspace and session, the persisted snapshot and, for a
    /// durable redo, the inverse's binding to that snapshot before calling.
    /// This uses the same hidden Git lock and checked file swaps as restore.
    pub async fn restore_record(&self, record: &SnapshotRecord) -> Result<(), SnapshotError> {
        self.restore_record_checked(record, |install| install())
            .await
    }

    pub(crate) async fn restore_record_checked(
        &self,
        record: &SnapshotRecord,
        authorize: impl FnOnce(&mut Install<'_>) -> Result<(), SnapshotError> + Send + 'static,
    ) -> Result<(), SnapshotError> {
        if !crate::git_review::is_hex_oid(&record.git_tree_oid)
            || record.git_tree_oid.bytes().all(|byte| byte == b'0')
        {
            return Err(SnapshotError::Git("invalid snapshot tree id".to_owned()));
        }
        let manager = self.clone();
        let record = record.clone();
        run_blocking(move || {
            let _guard = manager.inner.acquire_lock()?;
            let plan = manager.inner.restore_targets(&record)?;
            manager.inner.restore_batch_checked(plan, authorize)
        })
        .await
    }

    /// T58: drop an ephemeral snapshot from memory (no-op for persisted ids or
    /// unknown ids). Used when a redo point is consumed, evicted or cleared.
    pub fn forget_ephemeral(&self, snapshot_id: Uuid) {
        if let Ok(mut ephemeral) = self.inner.ephemeral.lock() {
            ephemeral.remove(&snapshot_id);
        }
    }

    /// Number of ephemeral redo points currently held in memory.
    pub fn ephemeral_count(&self) -> usize {
        self.inner
            .ephemeral
            .lock()
            .map(|ephemeral| ephemeral.len())
            .unwrap_or(0)
    }
}

/// `${XDG_STATE_HOME:-$HOME/.local/state}` for the current process.
///
/// `XDG_STATE_HOME` takes precedence when set and non-empty. Otherwise
/// `$HOME/.local/state` is used, falling back to `%USERPROFILE%` on Windows.
/// Returns `None` when neither variable names a directory; tests should inject
/// an explicit state root through [`GitSnapshotManager::new`] rather than rely
/// on the ambient environment.
pub fn default_state_root() -> Option<PathBuf> {
    if let Some(xdg_state_home) = std::env::var_os("XDG_STATE_HOME") {
        if !xdg_state_home.is_empty() {
            return Some(PathBuf::from(xdg_state_home));
        }
    }
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))?;
    Some(PathBuf::from(home).join(".local").join("state"))
}

/// Deterministic BLAKE3 hex hash of the canonical, `/`-normalized workspace
/// path. Used as the hidden Git directory name.
pub fn workspace_hash(canonical_workspace_root: &Path) -> String {
    let normalized = normalize_path(canonical_workspace_root);
    blake3::hash(normalized.as_bytes()).to_hex().to_string()
}

#[async_trait]
impl SnapshotManager for GitSnapshotManager {
    async fn snapshot(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        let manager = self.clone();
        let worker = opencode_core::agent::snapshot_worker();
        let paths = paths.to_vec();
        run_blocking(move || {
            manager
                .inner
                .snapshot_blocking(session_id, message_id, &paths, worker)
        })
        .await
    }

    async fn restore(&self, snapshot_id: Uuid) -> Result<(), SnapshotError> {
        let manager = self.clone();
        run_blocking(move || manager.inner.restore_blocking(snapshot_id)).await
    }

    async fn latest(&self, session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        let manager = self.clone();
        run_blocking(move || manager.inner.latest_blocking(session_id)).await
    }
}

/// Run blocking snapshot work off the async runtime and map join failures to a
/// typed snapshot error.
async fn run_blocking<T, F>(work: F) -> Result<T, SnapshotError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, SnapshotError> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| SnapshotError::Other(format!("snapshot worker task failed: {error}")))?
}

impl Inner {
    fn check_profile(&self) -> Result<(), SnapshotError> {
        if let Some(profile) = &self.profile {
            profile.check(&self.git_dir)?;
            if let Some(id) = self.history_file.get() {
                if file_identity(&self.db_path) != Some(*id) {
                    return Err(history_state::unavailable());
                }
            }
        }
        Ok(())
    }

    fn acquire_lock(&self) -> Result<std::sync::MutexGuard<'_, ()>, SnapshotError> {
        let lock = self.git_lock.lock().map_err(|_| {
            SnapshotError::Other("snapshot git lock was poisoned by a previous panic".to_owned())
        })?;
        self.check_profile()?;
        Ok(lock)
    }

    fn snapshot_blocking(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
        worker: Option<Uuid>,
    ) -> Result<SnapshotRecord, SnapshotError> {
        let _guard = self.acquire_lock()?;
        let record = self.capture_locked(session_id, message_id, paths)?;
        let mut connection = self.open_database()?;
        if let Some(child) = worker {
            let storage_error = |e: rusqlite::Error| SnapshotError::Storage(e.to_string());
            let tx = connection.transaction().map_err(storage_error)?;
            insert_snapshot(&tx, &record)?;
            crate::worker_edits::link(&tx, &record, child)?;
            tx.commit().map_err(storage_error)?;
        } else {
            insert_snapshot(&connection, &record)?;
        }
        Ok(record)
    }

    /// T58: capture a hidden-Git tree without inserting a `snapshots` row.
    fn ephemeral_blocking(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        let _guard = self.acquire_lock()?;
        let record = self.capture_locked(session_id, message_id, paths)?;
        let mut ephemeral = self.ephemeral.lock().map_err(|_| {
            SnapshotError::Other(
                "snapshot redo-point lock was poisoned by a previous panic".to_owned(),
            )
        })?;
        ephemeral.insert(record.id, record.clone());
        Ok(record)
    }

    /// Shared capture body for persisted and ephemeral snapshots; the caller
    /// holds the Git lock.
    fn capture_locked(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        for path in paths {
            let relative = self.workspace_relative(path)?;
            if seen.insert(relative.clone()) {
                staging::check_parents(&self.canonical_workspace_root, &relative)?;
                files.push(relative);
            }
        }

        if staging::CHECK_CASE {
            for file in &mut files {
                if let staging::DiskEntry::Name(spelling) =
                    staging::disk_entry(&self.canonical_workspace_root, file)?
                {
                    *file = spelling;
                }
            }
        }
        self.ensure_git_dir()?;
        #[cfg(target_os = "macos")]
        {
            let aliases = self.git_spellings(&files)?;
            for path in &mut files {
                if let Some(spelling) = aliases.get(path) {
                    path.clone_from(spelling);
                }
            }
        }
        if staging::CHECK_CASE {
            seen.clear();
            files.retain(|path| seen.insert(path.clone()));
        }
        drop(seen);
        self.stage_snapshot_paths(&mut files)?;
        let git_tree_oid = write_tree_id(|| self.run_git(&["write-tree"]))?;

        let record = SnapshotRecord {
            id: Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid,
            files,
            created_at: now_millis(),
        };
        Ok(record)
    }

    /// Stage the workspace state for one snapshot.
    ///
    /// The **first** snapshot of a workspace seeds the hidden repository's
    /// index with a full `git add -A`, so its tree contains every non-ignored
    /// file and later restores of that snapshot see the whole workspace.
    ///
    /// Every later snapshot only restages the paths passed to
    /// [`SnapshotManager::snapshot`] (plus tracked paths that have since
    /// disappeared, so deletions are captured). The index persists between
    /// snapshots, so untouched files stay in later trees with their seeded
    /// content and `write-tree` stays O(touched paths) instead of O(workspace).
    /// Callers snapshot *before* mutating, so affected files normally exist;
    /// a missing untracked path is a not-yet-created target and there is
    /// nothing to stage for it yet.
    ///
    /// `--literal-pathspecs` keeps file names containing glob characters
    /// (`*`, `?`, `[`) from being interpreted as pathspec patterns.
    fn stage_snapshot_paths(&self, files: &mut [String]) -> Result<(), SnapshotError> {
        let index = staging::metadata(&self.git_dir.join("index"))?;
        let seed = index.is_none() || files.is_empty();
        if index.is_some_and(|meta| !meta.is_file()) {
            return Err(SnapshotError::Io(
                "snapshot index is not a regular file".into(),
            ));
        }
        let mut missing = HashSet::new();
        for (idx, relative) in files.iter().enumerate() {
            let path = self.canonical_workspace_root.join(relative);
            match staging::metadata(&path)? {
                Some(meta) if meta.is_dir() || (meta.is_symlink() && path.is_dir()) => {
                    return Err(SnapshotError::Other(format!(
                        "path {relative} is a directory; snapshots track files only"
                    )));
                }
                Some(_) => {}
                None => {
                    missing.insert(idx);
                }
            }
        }
        if seed {
            self.run_git_in(&["add", "-A"], None)?;
            if files.is_empty() {
                return Ok(());
            }
        }

        // Git may retain the previous capitalization after a case-only
        // rename. Stage by that exact index key, otherwise add can succeed
        // without capturing the changed bytes.
        let tracked = self.tracked_names(
            files
                .iter()
                .enumerate()
                .filter(|(idx, _)| seed || staging::CHECK_CASE || missing.contains(idx))
                .map(|(_, name)| name.as_str()),
        )?;
        let aliases = staging::case_aliases(
            &self.canonical_workspace_root,
            files
                .iter()
                .filter(|name| !tracked.contains(*name))
                .map(String::as_str),
            tracked.iter().map(String::as_str),
        )?;
        let mut stageable = Vec::new();
        for (idx, name) in files.iter_mut().enumerate() {
            if let Some(alias) = aliases.get(name) {
                name.clone_from(alias);
            }
            // A successful full add silently skips ignored files. Accepting
            // that absence would make undo delete pre-existing user data.
            if seed && !missing.contains(&idx) && !tracked.contains(name) {
                return Err(SnapshotError::Git(format!(
                    "existing file was not captured by the snapshot: {name}"
                )));
            }
            if !seed && (!missing.contains(&idx) || tracked.contains(name)) {
                stageable.push(name.clone());
            }
        }
        if stageable.is_empty() {
            return Ok(());
        }

        self.run_git_in(&["--literal-pathspecs", "add", "-A"], Some(&stageable))?;
        Ok(())
    }

    fn restore_blocking(&self, snapshot_id: Uuid) -> Result<(), SnapshotError> {
        let _guard = self.acquire_lock()?;
        let record = {
            let cached = {
                let ephemeral = self.ephemeral.lock().map_err(|_| {
                    SnapshotError::Other(
                        "snapshot redo-point lock was poisoned by a previous panic".to_owned(),
                    )
                })?;
                ephemeral.get(&snapshot_id).cloned()
            };
            match cached {
                Some(record) => record,
                None => {
                    let connection = self.open_database()?;
                    select_snapshot(&connection, snapshot_id)?
                        .ok_or(SnapshotError::NotFound(snapshot_id))?
                }
            }
        };
        self.restore_record_locked(&record)
    }

    fn restore_record_locked(&self, record: &SnapshotRecord) -> Result<(), SnapshotError> {
        let plan = self.restore_targets(record)?;
        self.restore_batch(plan)
    }

    /// Resolve a complete, unambiguous set of tree entries before either
    /// ordinary undo or a checked multi-snapshot rewind changes any file.
    fn restore_targets(
        &self,
        record: &SnapshotRecord,
    ) -> Result<Vec<RestoreTarget>, SnapshotError> {
        if !self.canonical_workspace_root.is_dir() {
            return Err(SnapshotError::Io(format!(
                "workspace root {} is not a directory",
                self.canonical_workspace_root.display()
            )));
        }
        let entries = self.list_tree(&record.git_tree_oid)?;
        // Resolve the entire undo scope before mutating anything. In
        // particular an older macOS record may retain the decomposed name
        // while Git stored the composed spelling. A missed blob must not
        // be interpreted as an instruction to delete a workspace file.
        // Older captures could list a child of a gitlink in the receipt
        // without storing its bytes. Even if the nested checkout has gone,
        // that absence must never authorize a deletion.
        let checkout_key = |name: &str| {
            if staging::CHECK_CASE {
                name.to_lowercase()
            } else {
                name.to_owned()
            }
        };
        let gitlinks: HashSet<_> = entries
            .iter()
            .filter(|(_, entry)| entry.kind == "commit")
            .map(|(raw, _)| checkout_key(&String::from_utf8_lossy(raw)))
            .collect();
        let mut plan = Vec::with_capacity(record.files.len());
        for relative in &record.files {
            let path = validate_relative_path(relative)?;
            staging::check_parents(&self.canonical_workspace_root, relative).map_err(|e| {
                SnapshotError::Other(format!("refusing to restore {relative}: {e}"))
            })?;
            if !gitlinks.is_empty()
                && relative
                    .match_indices('/')
                    .any(|(i, _)| gitlinks.contains(&checkout_key(&relative[..i])))
            {
                return Err(SnapshotError::Other(format!(
                    "snapshot path crosses a gitlink: {relative}"
                )));
            }
            let absolute = self.canonical_workspace_root.join(path);
            plan.push((relative, absolute, entries.get(relative.as_bytes())));
        }
        #[cfg(target_os = "macos")]
        let aliases = self.git_spellings(&record.files)?;
        #[cfg(not(target_os = "macos"))]
        let aliases = HashMap::<String, String>::new();
        for (relative, _, entry) in &mut plan {
            if let Some(stored) = aliases
                .get(relative.as_str())
                .and_then(|key| entries.get(key.as_bytes()))
            {
                if entry.is_some() {
                    return Err(SnapshotError::Other(format!(
                        "ambiguous Unicode spelling for snapshot path {relative}"
                    )));
                }
                *entry = Some(stored);
            }
        }
        let case_aliases = staging::case_aliases(
            &self.canonical_workspace_root,
            plan.iter()
                .filter(|(_, _, entry)| entry.is_none())
                .map(|(name, _, _)| aliases.get(name.as_str()).unwrap_or(name).as_str()),
            entries
                .keys()
                .filter_map(|raw| std::str::from_utf8(raw).ok()),
        )?;
        for (relative, _, entry) in &mut plan {
            let key = aliases.get(relative.as_str()).unwrap_or(relative);
            if let Some(spelling) = case_aliases.get(key) {
                *entry = entries.get(spelling.as_bytes());
            }
        }
        staging::check_restore_case(
            &self.canonical_workspace_root,
            plan.iter().map(|(name, _, entry)| {
                let key = aliases.get(name.as_str()).unwrap_or(name);
                (key.as_str(), entry.map(|blob| blob.oid.as_str()))
            }),
        )?;
        #[cfg(unix)]
        {
            // Older captures persisted Unix backslashes as separators and
            // invalid bytes as U+FFFD. If the tree still has such an entry,
            // its lossy alias is not a safe deletion target.
            let deletions: HashSet<_> = plan
                .iter()
                .filter(|(name, _, entry)| entry.is_none() && name.contains(['/', '\u{fffd}']))
                .map(|(name, _, _)| name.as_str())
                .collect();
            if !deletions.is_empty() {
                for raw in entries.keys() {
                    if raw.contains(&b'\\') || std::str::from_utf8(raw).is_err() {
                        let alias = String::from_utf8_lossy(raw).replace('\\', "/");
                        if deletions.contains(alias.as_str()) {
                            return Err(SnapshotError::Other(format!(
                                "ambiguous legacy snapshot path {alias}"
                            )));
                        }
                    }
                }
            }
        }
        for (relative, _, entry) in &plan {
            if let Some(entry) = entry {
                if entry.kind != "blob" {
                    return Err(SnapshotError::Git(format!(
                        "snapshot path {relative} is a {} rather than a file in tree {}",
                        entry.kind, record.git_tree_oid
                    )));
                }
            }
        }
        let root = &self.canonical_workspace_root;
        let targets = plan
            .into_iter()
            .map(|(name, path, entry)| {
                // Inspect each parent without following links. A regular file
                // proves absence only after all blob aliases have been resolved.
                let anchor = rewind::nearest(root, &path);
                if entry.is_some() || !anchor.as_ref().is_ok_and(|place| place.blocked()) {
                    if let Some(parent) = path.parent() {
                        ensure_restore_parent_inside(parent, root)?;
                    }
                }
                let parent = anchor
                    .map_err(|e| SnapshotError::Io(format!("refusing to restore {name}: {e}")))?;
                if entry.is_some() && parent.blocked() {
                    return Err(SnapshotError::Other(format!(
                        "refusing to restore a file behind a non-directory: {name}"
                    )));
                }
                Ok(RestoreTarget {
                    parent,
                    name: name.clone(),
                    path,
                    entry: entry.cloned(),
                })
            })
            .collect::<Result<Vec<_>, SnapshotError>>()?;
        self.check_deletions(&entries, &targets)?;
        Ok(targets)
    }

    fn latest_blocking(&self, session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        let _guard = self.acquire_lock()?;
        let connection = self.open_database()?;
        let session = session_id.to_string();
        let query = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM snapshots \
             WHERE session_id = ?1 ORDER BY created_at DESC, rowid DESC LIMIT 1"
        );
        let row = connection
            .query_row(&query, [&session], read_raw_row)
            .optional()
            .map_err(|error| {
                SnapshotError::Storage(format!(
                    "load latest snapshot for session {session_id}: {error}"
                ))
            })?;
        row.map(decode_record).transpose()
    }

    /// Convert a caller-supplied path into a normalized workspace-relative
    /// path, rejecting anything that resolves outside the workspace.
    fn workspace_relative(&self, input: &Path) -> Result<String, SnapshotError> {
        let candidate = if input.is_absolute() {
            normalize_lexical(input)
        } else {
            normalize_lexical(&self.workspace_root.join(input))
        };
        let relative = if let Ok(rest) = candidate.strip_prefix(&self.canonical_workspace_root) {
            rest.to_path_buf()
        } else if let Ok(rest) = candidate.strip_prefix(&self.workspace_root) {
            rest.to_path_buf()
        } else {
            let resolved = canonicalize_with_missing_tail(&candidate).map_err(|error| {
                SnapshotError::Io(format!("cannot resolve path {}: {error}", input.display()))
            })?;
            match resolved.strip_prefix(&self.canonical_workspace_root) {
                Ok(rest) => rest.to_path_buf(),
                Err(_) => {
                    return Err(SnapshotError::Other(format!(
                        "path {} is outside the workspace {}",
                        input.display(),
                        self.canonical_workspace_root.display()
                    )))
                }
            }
        };
        let mut cleaned = PathBuf::new();
        for component in relative.components() {
            match component {
                Component::Normal(part) => cleaned.push(part),
                _ => {
                    return Err(SnapshotError::Other(format!(
                        "path {} does not name a file inside the workspace {}",
                        input.display(),
                        self.canonical_workspace_root.display()
                    )))
                }
            }
        }
        if cleaned.as_os_str().is_empty() {
            return Err(SnapshotError::Other(format!(
                "path {} does not name a file inside the workspace {}",
                input.display(),
                self.canonical_workspace_root.display()
            )));
        }
        if cfg!(windows) && unsafe_windows_snapshot(&cleaned) {
            return Err(SnapshotError::Other(
                "unsupported Windows snapshot path".to_owned(),
            ));
        }
        if touches_git_metadata(&cleaned) {
            return Err(SnapshotError::Other(format!(
                "path {} points inside Git metadata, which snapshots never capture",
                input.display()
            )));
        }
        // A lossy string or a literal Unix backslash would turn into
        // another file when persisted as a slash-normalized UTF-8 name.
        if cleaned
            .to_str()
            .is_none_or(|name| name.contains('\0') || (!cfg!(windows) && name.contains('\\')))
        {
            return Err(SnapshotError::Other(
                "snapshot path cannot be represented as a normalized UTF-8 file name".into(),
            ));
        }
        Ok(normalize_path(&cleaned))
    }

    /// Create the hidden bare repository when it does not exist yet.
    fn ensure_git_dir(&self) -> Result<(), SnapshotError> {
        if let Some(profile) = &self.profile {
            // A direct manager may predate the database. Admit or reject the
            // selected file before touching a previously unseen hidden tree.
            drop(self.open_database()?);
            profile.prepare()?;
            self.check_profile()?;
        }
        if !self.git_dir.join("HEAD").is_file() {
            if let Some(parent) = self.git_dir.parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    SnapshotError::Io(format!(
                        "create snapshot directory {}: {error}",
                        parent.display()
                    ))
                })?;
            }
            // `git init` must not receive `GIT_WORK_TREE` (and needs no
            // `GIT_DIR`): it initializes the directory passed as its argument.
            let output = git_command(&self.git_dir, None)
                .args(["init", "--bare", "--quiet"])
                .arg(&self.git_dir)
                .output()
                .map_err(|error| {
                    SnapshotError::Git(format!(
                        "failed to run `git init --bare {}`: {error}",
                        self.git_dir.display()
                    ))
                })?;
            if !output.status.success() {
                return Err(SnapshotError::Git(format!(
                    "`git init --bare {}` failed with {}: {}",
                    self.git_dir.display(),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
        }
        self.exclude_nested_git_dir()
    }

    /// If the injected state root happens to live inside the workspace, keep the
    /// hidden repository out of the snapshotted tree via `info/exclude`.
    fn exclude_nested_git_dir(&self) -> Result<(), SnapshotError> {
        let canonical_git_dir =
            std::fs::canonicalize(&self.git_dir).unwrap_or_else(|_| self.git_dir.clone());
        let Ok(nested) = canonical_git_dir.strip_prefix(&self.canonical_workspace_root) else {
            return Ok(());
        };
        let pattern = format!("{}/", normalize_path(nested).trim_end_matches('/'));
        let exclude_path = self.git_dir.join("info").join("exclude");
        let existing = std::fs::read_to_string(&exclude_path).unwrap_or_default();
        if existing.lines().any(|line| line == pattern) {
            return Ok(());
        }
        if let Some(parent) = exclude_path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                SnapshotError::Io(format!(
                    "create git exclude directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(&pattern);
        updated.push('\n');
        std::fs::write(&exclude_path, updated).map_err(|error| {
            SnapshotError::Io(format!(
                "write git exclude file {}: {error}",
                exclude_path.display()
            ))
        })
    }

    /// Run one Git command against the hidden repository and workspace.
    fn run_git(&self, args: &[&str]) -> Result<Vec<u8>, SnapshotError> {
        self.run_git_in(args, Some(&[]))
    }

    /// Only add needs the current workspace bytes. Pure index/object queries
    /// use an empty short directory if the real root exceeds MAX_PATH.
    fn run_git_in(
        &self,
        args: &[&str],
        files: Option<&[String]>,
    ) -> Result<Vec<u8>, SnapshotError> {
        self.git_output(args, files, None, None)
    }

    fn git_output(
        &self,
        args: &[&str],
        files: Option<&[String]>,
        target: Option<&std::fs::File>,
        input: Option<&std::fs::File>,
    ) -> Result<Vec<u8>, SnapshotError> {
        let staging = staging::prepare(&self.git_work_tree, &self.git_dir, files)?;
        let work_tree = staging
            .as_ref()
            .map_or(self.git_work_tree.as_path(), tempfile::TempDir::path);
        let run = |dry_run: bool| -> Result<Vec<u8>, SnapshotError> {
            let mut command = git_command(&self.git_dir, Some(work_tree));
            command.args(args);
            if let Some(source) = input {
                command.stdin(source.try_clone().map_err(|error| {
                    SnapshotError::Io(format!("prepare snapshot input: {error}"))
                })?);
            }
            if let Some(target) = target {
                // A checked rewind can contain many large blobs. Stream each
                // one straight to its private, unopened-by-name staging file.
                command.stdout(target.try_clone().map_err(|error| {
                    SnapshotError::Io(format!("prepare snapshot output: {error}"))
                })?);
            }
            if let Some(names) = files.filter(|names| !names.is_empty()) {
                if dry_run {
                    command.arg("--dry-run").stdout(std::process::Stdio::null());
                }
                if staging::fits_argv(names) {
                    command.arg("--").args(names);
                } else {
                    command
                        .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
                        .stdin(staging::pathspec_file(names)?);
                }
            }
            let output = command.output().map_err(|error| {
                SnapshotError::Git(format!("failed to run `git {}`: {error}", args.join(" ")))
            })?;
            if !output.status.success() {
                return Err(SnapshotError::Git(format!(
                    "`git {}` failed with {}: {}",
                    args.join(" "),
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            Ok(output.stdout)
        };
        // Even a single Git add may stage valid names before returning an
        // error for an ignored path. Check the whole batch against the same
        // prepared tree first. Seeding and one-file captures need one add.
        if files.is_some_and(|names| names.len() > 1) {
            run(true)?;
        }
        run(false)
    }

    /// Parse `git ls-tree -r -z <tree>` into path (raw bytes) -> entry.
    fn list_tree(&self, tree_oid: &str) -> Result<HashMap<Vec<u8>, TreeEntry>, SnapshotError> {
        let output = self.run_git(&["ls-tree", "-r", "-z", tree_oid])?;
        let mut entries = HashMap::new();
        for raw_entry in output.split(|byte| *byte == 0) {
            if raw_entry.is_empty() {
                continue;
            }
            let Some(tab) = raw_entry.iter().position(|byte| *byte == b'\t') else {
                return Err(SnapshotError::Git(format!(
                    "unexpected `git ls-tree` entry for tree {tree_oid}"
                )));
            };
            let header = String::from_utf8_lossy(&raw_entry[..tab]);
            let mut fields = header.split_whitespace();
            let mode = fields.next();
            let Some(kind) = fields.next() else {
                return Err(SnapshotError::Git(format!(
                    "unexpected `git ls-tree` entry for tree {tree_oid}"
                )));
            };
            let Some(oid) = fields.next() else {
                return Err(SnapshotError::Git(format!(
                    "unexpected `git ls-tree` entry for tree {tree_oid}"
                )));
            };
            entries.insert(
                raw_entry[tab + 1..].to_vec(),
                TreeEntry {
                    regular: matches!(mode, Some("100644" | "100755")),
                    #[cfg(unix)]
                    executable: mode == Some("100755"),
                    kind: kind.to_owned(),
                    oid: oid.to_owned(),
                },
            );
        }
        Ok(entries)
    }

    /// Use the same guarded local database admission as the chat runtime.
    fn open_database(&self) -> Result<Connection, SnapshotError> {
        let db = SqliteRepository::snapshot_connection(&self.db_path, &self.history_file).map_err(
            |_| {
                SnapshotError::Storage(
                    "The local snapshot database is unavailable or changed.".into(),
                )
            },
        )?;
        db.busy_timeout(Duration::from_secs(10)).map_err(|error| {
            SnapshotError::Storage(format!("configure sqlite busy timeout: {error}"))
        })?;
        Ok(db)
    }
}

/// Git for Windows applies MAX_PATH when changing directories, even with
/// core.longpaths enabled. Only the child process gets a short path. Canonical
/// containment checks, hashing, SQLite and restore keep using the real root.
#[derive(Debug, Clone)]
pub(crate) struct GitWorktreePath {
    path: PathBuf,
    #[cfg(windows)]
    _junction: Option<Arc<TemporaryJunction>>,
}

impl GitWorktreePath {
    pub(crate) fn new(path: &Path) -> Result<Self, SnapshotError> {
        let path = strip_verbatim_prefix(path);
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            if path.as_os_str().encode_wide().count() >= 260 {
                let junction = TemporaryJunction::create(&path).map_err(|error| {
                    SnapshotError::Io(format!(
                        "cannot prepare a short Git workspace path: {error}"
                    ))
                })?;
                return Ok(Self {
                    path: junction.path.clone(),
                    _junction: Some(Arc::new(junction)),
                });
            }
        }
        Ok(Self {
            path,
            #[cfg(windows)]
            _junction: None,
        })
    }

    pub(crate) fn as_path(&self) -> &Path {
        &self.path
    }
}

/// Own just the newly created directory entry. Never recursively clean up a
/// junction: its target is the user's workspace. Keep the handle open without
/// write or delete sharing so the entry cannot be retargeted or replaced.
#[cfg(windows)]
#[derive(Debug)]
struct TemporaryJunction {
    path: PathBuf,
    handle: Option<std::fs::File>,
}

#[cfg(windows)]
impl Drop for TemporaryJunction {
    fn drop(&mut self) {
        drop(self.handle.take());
        let _ = std::fs::remove_dir(&self.path);
    }
}

#[cfg(windows)]
impl TemporaryJunction {
    // Some Git for Windows builds expand a junction while normalizing paths.
    // Prefer the volume's existing DOS names in the target if available.
    // GetShortPathNameW never creates a mapping or changes the filesystem.
    fn target_name(canonical: &Path, local: &Path) -> Vec<u16> {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

        let mut input: Vec<u16> = canonical.as_os_str().encode_wide().collect();
        input.push(0);
        // Room for the verbatim prefix and a conventional drive path.
        let mut buffer = [0u16; 264];
        // SAFETY: input is NUL-terminated and the output capacity is given
        // in WCHARs. A larger required size is treated as unavailable.
        let len =
            unsafe { GetShortPathNameW(input.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) }
                as usize;
        if len > 0 && len < buffer.len() {
            let candidate = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len]));
            if std::fs::canonicalize(&candidate).as_deref().ok() == Some(canonical) {
                return strip_verbatim_prefix(&candidate)
                    .as_os_str()
                    .encode_wide()
                    .collect();
            }
        }
        local.as_os_str().encode_wide().collect()
    }

    fn create(target: &Path) -> std::io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        use windows_sys::Win32::System::{Ioctl::FSCTL_SET_REPARSE_POINT, IO::DeviceIoControl};

        let canonical = std::fs::canonicalize(target)?;
        let local = strip_verbatim_prefix(&canonical);
        if !matches!(local.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
        {
            return Err(std::io::Error::other("junctions require a local drive"));
        }
        let data = mount_point_buffer(&Self::target_name(&canonical, &local))?;
        // Create a new directory atomically. Transfer cleanup to the
        // non-recursive guard before turning it into a reparse point.
        let temporary = std::fs::canonicalize(std::env::temp_dir())?;
        if temporary.starts_with(&canonical) {
            return Err(std::io::Error::other(
                "temporary Git path would be inside the workspace",
            ));
        }
        let dir = tempfile::Builder::new()
            .prefix("tc-git-")
            .tempdir_in(strip_verbatim_prefix(&temporary))?;
        let mut junction = Self {
            path: dir.keep(),
            handle: None,
        };
        let file = std::fs::OpenOptions::new()
            .write(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&junction.path)?;
        let mut returned = 0;
        // SAFETY: file owns the writable directory handle; data is a bounded
        // REPARSE_DATA_BUFFER and returned is live for this synchronous call.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                data.as_ptr().cast(),
                data.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        junction.handle = Some(file);
        if std::fs::canonicalize(&junction.path)? != canonical {
            return Err(std::io::Error::other(
                "short Git path resolved to a different workspace",
            ));
        }
        Ok(junction)
    }
}

/// Windows mount-point reparse records contain byte offsets into a UTF-16
/// path buffer. The substitute name is an absolute NT path; the display name
/// is the ordinary drive path. Neither length includes its NUL terminator.
#[cfg(any(windows, test))]
fn mount_point_buffer(target: &[u16]) -> std::io::Result<Vec<u8>> {
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xa000_0003;
    const MAX_REPARSE_BYTES: usize = 16 * 1024;
    let nt_prefix = r"\??\".encode_utf16().collect::<Vec<_>>();
    let size = 16 + (nt_prefix.len() + 2 * target.len() + 2) * 2;
    if size > MAX_REPARSE_BYTES || target.contains(&0) {
        return Err(std::io::Error::other(
            "invalid or oversized Git junction path",
        ));
    }
    let substitute_bytes = (nt_prefix.len() + target.len()) * 2;
    let mut data = Vec::with_capacity(size);
    data.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    for field in [
        size - 8,
        0,
        0,
        substitute_bytes,
        substitute_bytes + 2,
        target.len() * 2,
    ] {
        data.extend((field as u16).to_le_bytes());
    }
    for unit in nt_prefix
        .into_iter()
        .chain(target.iter().copied())
        .chain([0])
        .chain(target.iter().copied())
        .chain([0])
    {
        data.extend(unit.to_le_bytes());
    }
    Ok(data)
}

/// Global options shared by repository review and hidden snapshots. Keep all
/// of them before the subcommand, including when initializing a bare repo.
pub(crate) fn git_process(workspace: Option<&Path>) -> Command {
    let mut command = Command::new("git");
    // Hidden repositories and workspace Git helpers have no reason to
    // select the parent application's conversation store.
    command.env_remove("OPENCODE_RS_DB");
    for (key, _) in std::env::vars_os() {
        if key.eq_ignore_ascii_case("OPENCODE_RS_DB") {
            command.env_remove(key);
        }
    }
    command
        .args(["-c", "core.longpaths=true"])
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
        // Let Git change directories itself. CreateProcess limits the length
        // of its initial working directory independently of core.longpaths.
        if let Some(path) = workspace {
            command.arg("-C").arg(strip_verbatim_prefix(path));
        }
    }
    #[cfg(not(windows))]
    if let Some(path) = workspace {
        command.current_dir(path);
    }
    command
}

/// Build a `git` command isolated from the user's global and system Git config.
///
/// With `work_tree` set, the command is pointed at the hidden repository and
/// that workspace work tree; without it, `git init` operates purely on its
/// path argument.
pub(crate) fn git_command(git_dir: &Path, work_tree: Option<&Path>) -> Command {
    let mut command = git_process(work_tree);
    // Even git init can inherit an unusable current directory from a CLI
    // launched inside a deep checkout. Use the short absolute location.
    #[cfg(windows)]
    if let Some(base) = work_tree
        .or_else(|| git_dir.parent())
        .filter(|dir| dir.is_absolute())
    {
        command.current_dir(base);
    }
    // A CLI started by a Git hook may inherit the user's repository and
    // index. Never let hidden snapshots stage files in that repository.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG",
        "GIT_ATTR_SOURCE",
        "GIT_TEMPLATE_DIR",
        "GIT_EXTERNAL_DIFF",
        "GIT_PREFIX",
        "GIT_QUARANTINE_PATH",
        "GIT_LITERAL_PATHSPECS",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
    ] {
        command.env_remove(key);
    }
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    command.env("GIT_CONFIG_GLOBAL", null_device());
    if work_tree.is_some() {
        command.env("GIT_DIR", git_dir);
        // git_process already selected this directory with -C (Windows) or
        // current_dir (Unix). An absolute GIT_WORK_TREE makes Git walk each
        // component again, dereferencing a short Windows junction before
        // core.longpaths can take effect. "." keeps Git at the selected root.
        command.env("GIT_WORK_TREE", ".");
    }
    command
}

/// A null device path usable as an empty Git config file.
fn null_device() -> &'static str {
    if cfg!(windows) {
        "NUL"
    } else {
        "/dev/null"
    }
}

/// Remove a Windows verbatim path prefix (`\\?\`) so external tools such as
/// `git` receive ordinary drive or UNC paths. No-op on non-Windows platforms.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                // Other verbatim namespaces (such as volume GUIDs) cannot
                // safely be interpreted as ordinary relative paths.
                if matches!(rest.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic())
                {
                    return PathBuf::from(rest);
                }
            }
        }
    }
    path.to_path_buf()
}

/// Absolute, lexically normalized form of `path` without touching the
/// filesystem.
fn absolute_lexical(path: &Path) -> Result<PathBuf, SnapshotError> {
    if path.is_absolute() {
        Ok(normalize_lexical(path))
    } else {
        let current = std::env::current_dir().map_err(|error| {
            SnapshotError::Io(format!("cannot read current directory: {error}"))
        })?;
        Ok(normalize_lexical(&current.join(path)))
    }
}

/// Canonicalize `path`, tolerating a tail that does not exist yet by resolving
/// the deepest existing ancestor and re-appending the missing components.
fn canonicalize_with_missing_tail(path: &Path) -> std::io::Result<PathBuf> {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path.to_path_buf();
    loop {
        match std::fs::canonicalize(&cursor) {
            Ok(mut resolved) => {
                for part in tail.iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(error) => match (cursor.file_name(), cursor.parent()) {
                (Some(name), Some(parent)) => {
                    tail.push(name.to_os_string());
                    cursor = parent.to_path_buf();
                }
                _ => return Err(error),
            },
        }
    }
}

/// Require the nearest existing ancestor of a restore `parent` directory to
/// resolve inside the canonical workspace root.
///
/// Missing trailing directories are allowed (they are created inside the
/// workspace afterwards), but an existing symlinked ancestor that points
/// outside is rejected before any `create_dir_all` or `remove_file` call can
/// follow it.
fn ensure_restore_parent_inside(parent: &Path, root: &Path) -> Result<(), SnapshotError> {
    let mut cursor = parent.to_path_buf();
    loop {
        match std::fs::canonicalize(&cursor) {
            Ok(canonical) => {
                if canonical.starts_with(root) {
                    return Ok(());
                }
                return Err(SnapshotError::Other(format!(
                    "refusing to restore into `{}`: it resolves outside the workspace {}",
                    canonical.display(),
                    root.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(SnapshotError::Io(format!(
                        "restore parent {} has no existing ancestor",
                        parent.display()
                    )));
                };
                let _ = name;
                if !cursor.pop() {
                    return Err(SnapshotError::Io(format!(
                        "restore parent {} has no existing ancestor",
                        parent.display()
                    )));
                }
            }
            Err(error) => {
                return Err(SnapshotError::Io(format!(
                    "resolve restore parent {}: {error}",
                    cursor.display()
                )));
            }
        }
    }
}

/// Validate a stored normalized workspace-relative path before joining it to
/// the workspace root.
pub(crate) fn validate_relative_path(relative: &str) -> Result<PathBuf, SnapshotError> {
    if relative.is_empty()
        || relative.contains(['\\', '\0'])
        || (cfg!(windows) && unsafe_windows_snapshot(Path::new(relative)))
    {
        return Err(SnapshotError::Other(format!(
            "invalid snapshot path `{relative}`"
        )));
    }
    let mut cleaned = PathBuf::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => cleaned.push(part),
            _ => {
                return Err(SnapshotError::Other(format!(
                    "snapshot path `{relative}` escapes the workspace"
                )))
            }
        }
    }
    if cleaned.as_os_str().is_empty() {
        return Err(SnapshotError::Other(format!(
            "invalid snapshot path `{relative}`"
        )));
    }
    if touches_git_metadata(&cleaned) {
        return Err(SnapshotError::Other(format!(
            "snapshot path `{relative}` points inside Git metadata, which snapshots never touch"
        )));
    }
    Ok(cleaned)
}

/// Stored paths always use forward slashes. Disallow Windows aliases of
/// metadata directories and streams before joining any stored path to a root.
fn unsafe_windows_snapshot(relative: &Path) -> bool {
    relative.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        name.contains(':')
            || name.ends_with(['.', ' '])
            || name.eq_ignore_ascii_case(".git")
            || name.eq_ignore_ascii_case("git~1")
    })
}

/// Whether a workspace-relative path points at Git metadata (any `.git`
/// component). Snapshots must never capture, restore or remove the user's
/// `.git`, so such paths are rejected as a typed error.
fn touches_git_metadata(relative: &Path) -> bool {
    relative
        .components()
        .any(|component| matches!(component, Component::Normal(part) if part.eq_ignore_ascii_case(".git")))
}

type RawSnapshotRow = (String, String, String, String, String, i64);

fn read_raw_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSnapshotRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}

fn parse_uuid(value: &str, field: &str) -> Result<Uuid, SnapshotError> {
    Uuid::parse_str(value).map_err(|error| {
        SnapshotError::Storage(format!(
            "invalid {field} uuid `{value}` in snapshots table: {error}"
        ))
    })
}

fn decode_record(raw: RawSnapshotRow) -> Result<SnapshotRecord, SnapshotError> {
    let (id, session_id, message_id, git_tree_oid, files_json, created_at) = raw;
    let files: Vec<String> = serde_json::from_str(&files_json)
        .map_err(|error| SnapshotError::Storage(format!("decode snapshots.files_json: {error}")))?;
    Ok(SnapshotRecord {
        id: parse_uuid(&id, "snapshot")?,
        session_id: parse_uuid(&session_id, "session")?,
        message_id: parse_uuid(&message_id, "message")?,
        git_tree_oid,
        files,
        created_at,
    })
}

fn insert_snapshot(connection: &Connection, record: &SnapshotRecord) -> Result<(), SnapshotError> {
    let files_json = serde_json::to_string(&record.files)
        .map_err(|error| SnapshotError::Storage(format!("encode snapshots.files_json: {error}")))?;
    connection
        .execute(
            "INSERT INTO snapshots \
             (id, session_id, message_id, git_tree_oid, files_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                record.id.to_string(),
                record.session_id.to_string(),
                record.message_id.to_string(),
                record.git_tree_oid,
                files_json,
                record.created_at,
            ],
        )
        .map_err(|error| {
            SnapshotError::Storage(format!("insert snapshot {}: {error}", record.id))
        })?;
    Ok(())
}

fn select_snapshot(
    connection: &Connection,
    snapshot_id: Uuid,
) -> Result<Option<SnapshotRecord>, SnapshotError> {
    let id = snapshot_id.to_string();
    let query = format!("SELECT {SNAPSHOT_COLUMNS} FROM snapshots WHERE id = ?1");
    let row = connection
        .query_row(&query, [&id], read_raw_row)
        .optional()
        .map_err(|error| SnapshotError::Storage(format!("load snapshot {snapshot_id}: {error}")))?;
    row.map(decode_record).transpose()
}

/// A successful write-tree always prints an object ID, even for an empty
/// index. If stdout was empty, repeat just this content-addressed operation
/// once under the same snapshot lock. Never restage the workspace here.
fn write_tree_id(
    mut write: impl FnMut() -> Result<Vec<u8>, SnapshotError>,
) -> Result<String, SnapshotError> {
    let mut bytes = write()?;
    if bytes.trim_ascii().is_empty() {
        bytes = write()?;
    }
    let oid = std::str::from_utf8(bytes.trim_ascii()).unwrap_or_default();
    if !crate::git_review::is_hex_oid(oid) || oid.bytes().all(|b| b == b'0') {
        return Err(SnapshotError::Git(
            "`git write-tree` did not return a valid tree id".to_owned(),
        ));
    }
    Ok(oid.to_owned())
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[tokio::test]
    async fn restore_record_preserves_batch_checks_without_reopening_detached_storage() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let db = root.path().join("absent/history.db");
        let manager =
            GitSnapshotManager::new(workspace.clone(), root.path().join("state"), db.clone())
                .unwrap();
        let note = workspace.join("note.txt");
        std::fs::write(&note, "saved").unwrap();
        let record = manager
            .snapshot_ephemeral(Uuid::new_v4(), Uuid::new_v4(), &[PathBuf::from("note.txt")])
            .await
            .unwrap();
        manager.forget_ephemeral(record.id);
        std::fs::write(&note, "new").unwrap();
        let mut unsafe_record = record.clone();
        unsafe_record.files.push("../outside".to_owned());
        assert!(manager.restore_record(&unsafe_record).await.is_err());
        unsafe_record = record.clone();
        unsafe_record.git_tree_oid = "--invalid".to_owned();
        assert!(manager.restore_record(&unsafe_record).await.is_err());
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "new");
        assert!(!root.path().join("outside").exists());
        manager.restore_record(&record).await.unwrap();
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "saved");
        assert!(!db.parent().unwrap().exists());
    }

    #[test]
    fn tree_id_retries_only_empty_success_and_rejects_malformed_output() {
        for width in [40, 64] {
            let expected = "a".repeat(width);
            let mut replies = [Vec::new(), format!("{expected}\r\n").into_bytes()].into_iter();
            assert_eq!(
                write_tree_id(|| Ok(replies.next().unwrap())).unwrap(),
                expected
            );
            assert!(replies.next().is_none());
        }
        for (output, calls) in [
            ("\n".to_owned(), 2),
            ("a".repeat(39), 1),
            ("g".repeat(40), 1),
            ("0".repeat(64), 1),
            (format!("{}\n{}", "a".repeat(40), "a".repeat(40)), 1),
        ] {
            let mut attempts = 0;
            let result = write_tree_id(|| {
                attempts += 1;
                Ok(output.as_bytes().to_vec())
            });
            assert!(result.is_err());
            assert_eq!(attempts, calls);
        }
        let mut attempts = 0;
        let failure = write_tree_id(|| {
            attempts += 1;
            Err(SnapshotError::Git("index locked".into()))
        });
        assert!(matches!(failure, Err(SnapshotError::Git(message)) if message=="index locked"));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn deep_git_junction_uses_byte_offsets_and_bounded_utf16_paths() {
        let path = r"C:\deep folder\📁";
        let units: Vec<_> = path.encode_utf16().collect();
        let data = mount_point_buffer(&units).unwrap();
        let field = |index| usize::from(u16::from_le_bytes([data[index], data[index + 1]]));
        assert_eq!(&data[..4], &[3, 0, 0, 160]);
        assert_eq!(field(4), data.len() - 8);
        assert_eq!(field(6), 0);
        assert_eq!(field(8), 0);
        assert_eq!(field(10), units.len() * 2 + 8);
        assert_eq!(field(12), field(10) + 2);
        assert_eq!(field(14), units.len() * 2);
        let names = data[16..]
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect::<Vec<_>>();
        assert_eq!(
            String::from_utf16(&names).unwrap(),
            format!("\\??\\{path}\0{path}\0")
        );
        assert!(mount_point_buffer(&vec![65; 10_000]).is_err());
        assert!(mount_point_buffer(&[65, 0, 66]).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn deep_git_junction_only_removes_its_own_entry_after_last_owner() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("folder name/".repeat(26));
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("keep.txt"), "untouched").unwrap();
        let first = GitWorktreePath::new(&workspace).unwrap();
        let second = first.clone();
        let short = first.as_path().to_owned();
        assert_ne!(short, workspace);
        assert_eq!(
            std::fs::canonicalize(&short).unwrap(),
            std::fs::canonicalize(&workspace).unwrap()
        );
        drop(first);
        assert!(short.join("keep.txt").is_file());
        drop(second);
        assert!(std::fs::symlink_metadata(short).is_err());
        assert_eq!(
            std::fs::read_to_string(workspace.join("keep.txt")).unwrap(),
            "untouched"
        );
    }

    #[test]
    #[cfg(windows)]
    fn deep_git_process_uses_ordinary_paths_as_global_options() {
        let root = Path::new(r"\\?\C:\deep folder\workspace");
        let mut git = git_process(Some(root));
        git.arg("status");
        assert!(git.get_current_dir().is_none());
        assert_eq!(
            git.get_args().collect::<Vec<_>>(),
            [
                "-c",
                "core.longpaths=true",
                "-C",
                r"C:\deep folder\workspace",
                "status"
            ]
        );
        let volume = Path::new(r"\\?\Volume{example}\workspace");
        assert_eq!(strip_verbatim_prefix(volume), volume);
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\UNC\server\share\workspace")),
            Path::new(r"\\server\share\workspace")
        );
    }

    #[tokio::test]
    async fn deep_git_snapshot_captures_and_restores_beyond_max_path() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("nested folder/".repeat(21));
        std::fs::create_dir_all(&workspace).unwrap();
        let target = workspace.join("file.txt");
        std::fs::write(&target, b"before\n").unwrap();
        let manager = GitSnapshotManager::new(
            workspace,
            temp.path().join("state"),
            temp.path().join("snapshots.db"),
        )
        .unwrap();
        let record = manager
            .snapshot_ephemeral(
                Uuid::new_v4(),
                Uuid::new_v4(),
                std::slice::from_ref(&target),
            )
            .await
            .unwrap();
        assert_eq!(record.files, ["file.txt"]);
        std::fs::write(&target, b"after\n").unwrap();
        manager.restore(record.id).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"before\n");
    }

    #[tokio::test]
    async fn deep_git_incremental_capture_keeps_ignores_and_only_restores_recorded_files() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("nested folder/".repeat(21));
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        let target = workspace.join("src/file.txt");
        let sibling = workspace.join("sibling.txt");
        std::fs::write(workspace.join("src/.gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(workspace.join("src/ignored.txt"), "ignored").unwrap();
        std::fs::write(&target, "before").unwrap();
        std::fs::write(&sibling, "original").unwrap();
        let manager = GitSnapshotManager::new(
            workspace,
            temp.path().join("state"),
            temp.path().join("snapshots.db"),
        )
        .unwrap();
        let session = Uuid::new_v4();
        let first = manager
            .snapshot_ephemeral(session, Uuid::new_v4(), std::slice::from_ref(&target))
            .await
            .unwrap();
        let tree = manager.inner.list_tree(&first.git_tree_oid).unwrap();
        assert!(tree.contains_key(b"sibling.txt".as_slice()));
        assert!(!tree.contains_key(b"src/ignored.txt".as_slice()));
        std::fs::write(&sibling, "later").unwrap();
        std::fs::remove_file(&target).unwrap();
        let deleted = manager
            .snapshot_ephemeral(session, Uuid::new_v4(), std::slice::from_ref(&target))
            .await
            .unwrap();
        assert_eq!(deleted.files, ["src/file.txt"]);
        manager.restore(first.id).await.unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "before");
        manager.restore(deleted.id).await.unwrap();
        assert!(!target.exists());
        assert_eq!(std::fs::read_to_string(sibling).unwrap(), "later");
    }

    #[test]
    fn windows_snapshot_paths_never_alias_metadata_or_streams() {
        for path in [
            "src/.Git/config",
            "GIT~1/HEAD",
            "nested/.git. /HEAD",
            "a:b",
            "ok/file:secret",
        ] {
            assert!(unsafe_windows_snapshot(Path::new(path)), "{path}");
        }
        for path in ["git/config", ".github/actions", "docs/hello world.md"] {
            assert!(!unsafe_windows_snapshot(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn snapshot_git_drops_inherited_repository_overrides() {
        let cmd = git_command(Path::new("state"), Some(Path::new("workspace")));
        let env: std::collections::HashMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            env.get(std::ffi::OsStr::new("GIT_WORK_TREE")),
            Some(&Some(std::ffi::OsStr::new(".")))
        );
        for name in [
            "OPENCODE_RS_DB",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_CONFIG_COUNT",
            "GIT_OBJECT_DIRECTORY",
            "GIT_LITERAL_PATHSPECS",
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
        ] {
            assert_eq!(env.get(std::ffi::OsStr::new(name)), Some(&None));
        }
    }
}
