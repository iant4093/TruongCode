//! Durable per-workspace undo/redo history for the CLI (`undo` / `redo`).
//!
//! The TUI and desktop hosts keep the T58 `SnapshotHistory` in memory for
//! the lifetime of one runtime. The CLI is a sequence of short-lived processes,
//! so `opencode-rs undo` followed by `opencode-rs redo` would otherwise start
//! with an empty redo stack. This module applies the same T58 rules on top of
//! the same real snapshot APIs:
//!
//! * **Undo** restores the newest still-undoable persisted snapshot of the
//!   session (walking back through snapshots across invocations). Before the
//!   restore, the current workspace state for that snapshot's file scope is
//!   captured with [`GitSnapshotManager::snapshot_ephemeral`] — a real hidden
//!   Git tree that is deliberately **not** inserted into the `snapshots` table,
//!   so Review baselines, rewind planning, exports and histories stay clean.
//!   The capture's metadata (tree id, files, ids) is written to a small sidecar
//!   file under `${XDG_STATE_HOME}/opencode-rs/cli-history/<workspace-hash>.json`;
//!   file contents never leave the hidden Git directory.
//! * **Redo** restores a verified inverse with the same checked file swaps
//!   as ordinary restore. It never inserts a temporary database row. The
//!   matching local snapshot rejoins undo so repeated cycles keep working.
//! * **Bounds / invalidation** — at most [`MAX_REDO_POINTS`] redo points are
//!   kept per session. A new persisted snapshot row (a new agent edit/turn)
//!   clears the redo stack and is appended to the current undo branch; deleted
//!   rows (rewind/delete) rebuild the undo stack from the database. This is the
//!   persisted counterpart of the T58 in-memory rules.
//! * **Session choice** — `--session <uuid>` selects one session. Without it,
//!   `undo` picks the most recently updated local session that has a snapshot (the
//!   pre-T58 CLI rule, preserved), and `redo` picks the session whose redo stack
//!   was touched most recently.
//!
//! The sidecar contains only IDs, paths and timestamps — never file contents,
//! prompt text, provider secrets or tokens. It is written atomically with
//! `0600` permissions on Unix and ignored (starting from an empty history) when
//! missing, unreadable or corrupt.
//!
//! Note: the TUI/desktop `SnapshotHistory` stays in-memory by design; this
//! durable history is CLI-specific and does not share redo points with a
//! running desktop/TUI process.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use opencode_core::snapshot::{SnapshotError, SnapshotRecord};
use opencode_integrations::config::ConfigError;
use opencode_storage::repository::{SessionRecord, SqliteRepository, StorageError};
use opencode_storage::snapshots::{workspace_hash, GitSnapshotManager};

use crate::local_context::file;
use crate::runtime::{canonicalize_workspace, config_paths, RuntimeError};

/// Version of the CLI history sidecar format. Files with another version are
/// treated as empty (the redo stack is in-memory elsewhere, so nothing durable
/// is lost that `undo` itself depends on).
pub const HISTORY_VERSION: u32 = 1;
/// Maximum number of redo points kept per session, matching T58.
pub const MAX_REDO_POINTS: usize = 10;

/// Typed failures of a CLI undo/redo step.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// `--session` names an unknown session.
    #[error("session `{0}` was not found")]
    SessionNotFound(Uuid),
    /// The explicit session has no recorded snapshot to undo.
    #[error("no snapshot is recorded for session `{0}`")]
    NoSnapshot(Uuid),
    /// No session in the workspace has a snapshot to undo.
    #[error("no snapshots are recorded yet; run a turn that mutates a file first")]
    NoSnapshots,
    /// The explicit session has no redo point waiting.
    #[error("nothing to redo for session `{0}`: undo a snapshot first")]
    NothingToRedoFor(Uuid),
    /// No session in the workspace has a redo point waiting.
    #[error(
        "nothing to redo: no undone snapshot is waiting in this workspace (a new edit clears redo)"
    )]
    NothingToRedo,
    /// SQLite persistence failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// Configuration path resolution failed.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// Snapshot capture or restore failed.
    #[error(transparent)]
    Snapshot(#[from] SnapshotError),
    /// History sidecar serialization failed.
    #[error("failed to serialize the CLI undo history: {0}")]
    Json(#[from] serde_json::Error),
    /// History sidecar I/O failed.
    #[error("failed to access the CLI undo history: {0}")]
    HistoryFile(std::io::Error),
}

impl From<RuntimeError> for HistoryError {
    fn from(error: RuntimeError) -> Self {
        match error {
            RuntimeError::SessionNotFound(id) => HistoryError::SessionNotFound(id),
            RuntimeError::NoSnapshot(id) => HistoryError::NoSnapshot(id),
            RuntimeError::NoSnapshots => HistoryError::NoSnapshots,
            RuntimeError::Config(error) => HistoryError::Config(error),
            RuntimeError::Storage(error) => HistoryError::Storage(error),
            RuntimeError::Snapshot(error) => HistoryError::Snapshot(error),
            other => HistoryError::HistoryFile(std::io::Error::other(other)),
        }
    }
}

/// One completed undo/redo step, with the remaining stack depths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryOutcome {
    /// Session the step applied to.
    pub session_id: Uuid,
    /// Restored snapshot id: the persisted row for undo, the hidden-Git redo
    /// point for redo (ephemeral; never a `snapshots` row after the command).
    pub snapshot_id: Uuid,
    /// Workspace-relative files recorded by the restored snapshot.
    pub restored_files: Vec<String>,
    /// Persisted snapshots still available to undo.
    pub undo_available: usize,
    /// Redo points still available to redo.
    pub redo_available: usize,
}

// ---------------------------------------------------------------------------
// Sidecar format
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryFile {
    version: u32,
    #[serde(default)]
    next_seq: u64,
    #[serde(default)]
    sessions: BTreeMap<String, SessionState>,
}

impl Default for HistoryFile {
    fn default() -> Self {
        Self {
            version: HISTORY_VERSION,
            next_seq: 0,
            sessions: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SessionState {
    #[serde(default)]
    initialized: bool,
    /// Persisted snapshot ids observed at the last sync.
    #[serde(default)]
    known: BTreeSet<Uuid>,
    /// Persisted snapshots still undoable, oldest first (newest last).
    #[serde(default)]
    undo: Vec<Uuid>,
    /// Redo points, oldest first (newest last, popped LIFO).
    #[serde(default)]
    redo: Vec<RedoPoint>,
    /// Persisted snapshot restored by the last undo (idempotent bottom undo).
    #[serde(default)]
    last_undone: Option<Uuid>,
    /// Monotonic sequence of the last undo/redo step (used to pick the most
    /// recently undone session when `--session` is omitted).
    #[serde(default)]
    touched: u64,
}

/// One redo point: the pre-undo workspace tree plus the persisted snapshot
/// that undo restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RedoPoint {
    snapshot: SnapshotRecord,
    undo_snapshot_id: Uuid,
    // Original v1 files lack this field. If present it must be complete,
    // even when the JSON value is null.
    #[serde(
        default,
        deserialize_with = "read_origin",
        skip_serializing_if = "Option::is_none"
    )]
    origin: Option<Origin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Origin {
    session_created_at: i64,
    snapshot_created_at: i64,
    tree: String,
}

impl Origin {
    fn new(session: &SessionRecord, snapshot: &SnapshotRecord) -> Self {
        Self {
            session_created_at: session.created_at,
            snapshot_created_at: snapshot.created_at,
            tree: snapshot.git_tree_oid.clone(),
        }
    }
}

fn read_origin<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Origin>, D::Error> {
    Origin::deserialize(input).map(Some)
}

// ---------------------------------------------------------------------------
// Public operations
// ---------------------------------------------------------------------------

/// Undo the newest still-undoable snapshot of a session.
///
/// With `requested = None`, picks the most recently updated session that has a
/// persisted snapshot.
pub async fn undo(
    workspace_root: &Path,
    requested: Option<Uuid>,
) -> Result<HistoryOutcome, HistoryError> {
    let (scope, session, latest) = Scope::for_undo(workspace_root, requested)?;
    let snapshots = scope.snapshots(&session)?;
    if snapshots.last() != Some(&latest) {
        return Err(unavailable().into());
    }
    let state_path = history_path(&scope.manager)?;
    let mut history = load_history(&scope.manager, &state_path)?;
    let lookup = |id| snapshots.iter().find(|snapshot| snapshot.id == id);

    let key = session.id.to_string();
    let state = history.sessions.entry(key).or_default();
    sync_state(state, &snapshots);

    let outcome = if let Some(target) = state.undo.last().copied() {
        let target = lookup(target).ok_or(HistoryError::NoSnapshot(session.id))?;
        // Capture the pre-undo workspace state for the restored snapshot's
        // file scope as a real hidden-Git tree. It is registered in the
        // manager's in-process ephemeral table only to obtain its record; the
        // durable copy lives in the sidecar below.
        let paths: Vec<PathBuf> = target.files.iter().map(PathBuf::from).collect();
        scope.verify_snapshots(&session, &snapshots)?;
        let point = scope
            .manager
            .snapshot_ephemeral(session.id, target.message_id, &paths)
            .await?;
        scope.verify_snapshots(&session, &snapshots)?;
        if let Err(error) = scope.manager.restore_record(target).await {
            scope.manager.forget_ephemeral(point.id);
            return Err(error.into());
        }
        state.undo.retain(|id| *id != target.id);
        state.redo.push(RedoPoint {
            snapshot: point,
            undo_snapshot_id: target.id,
            origin: Some(Origin::new(&session, target)),
        });
        while state.redo.len() > MAX_REDO_POINTS {
            let evicted = state.redo.remove(0);
            scope.manager.forget_ephemeral(evicted.snapshot.id);
        }
        state.last_undone = Some(target.id);
        HistoryOutcome {
            session_id: session.id,
            snapshot_id: target.id,
            restored_files: target.files.clone(),
            undo_available: state.undo.len(),
            redo_available: state.redo.len(),
        }
    } else if let Some(last) = state.last_undone.and_then(lookup) {
        // Bottom of the stack: re-restore the snapshot that produced the
        // current oldest state (T58 idempotent repeat-undo behavior).
        scope.verify_snapshots(&session, &snapshots)?;
        scope.manager.restore_record(last).await?;
        HistoryOutcome {
            session_id: session.id,
            snapshot_id: last.id,
            restored_files: last.files.clone(),
            undo_available: state.undo.len(),
            redo_available: state.redo.len(),
        }
    } else {
        return Err(match requested {
            Some(id) => HistoryError::NoSnapshot(id),
            None => HistoryError::NoSnapshots,
        });
    };

    scope.verify_owner(&session)?;
    history.touch(session.id);
    save_history(&scope.manager, &state_path, &history)?;
    Ok(outcome)
}

/// Redo the newest matching redo point of a local session. Only reconcile
/// stacks already present in this workspace's sidecar.
pub async fn redo(
    workspace_root: &Path,
    requested: Option<Uuid>,
) -> Result<HistoryOutcome, HistoryError> {
    let Some(scope) = Scope::open(workspace_root)? else {
        return Err(requested.map_or(HistoryError::NothingToRedo, HistoryError::SessionNotFound));
    };
    let sessions = match requested {
        Some(id) => vec![scope.session(id)?],
        None => scope.sessions()?,
    };
    if sessions.is_empty() {
        return Err(HistoryError::NothingToRedo);
    }
    let state_path = history_path(&scope.manager)?;
    let mut history = load_history(&scope.manager, &state_path)?;
    let mut eligible = Vec::new();
    let mut cleared = Vec::new();
    for session in sessions {
        let Some(state) = history.sessions.get_mut(&session.id.to_string()) else {
            continue;
        };
        if state.redo.is_empty() {
            continue;
        }
        let snapshots = scope.snapshots(&session)?;
        sync_state(state, &snapshots);
        match state.redo.last() {
            None => cleared.push(session),
            Some(point) if point.matches(&scope, &session, &snapshots)? => {
                eligible.push((state.touched, session));
            }
            _ => {}
        }
    }
    let selected = eligible.into_iter().max_by_key(|(touched, row)| {
        (
            *touched,
            row.updated_at,
            row.created_at,
            std::cmp::Reverse(row.id),
        )
    });
    let missing = || requested.map_or(HistoryError::NothingToRedo, HistoryError::NothingToRedoFor);
    for session in &cleared {
        scope.verify_owner(session)?;
    }
    let Some((_, session)) = selected else {
        // An actual change to local snapshots clears stale redo. A failed
        // lookup, unknown owner or malformed inverse never writes a sidecar.
        if !cleared.is_empty() {
            save_history(&scope.manager, &state_path, &history)?;
        }
        return Err(missing());
    };
    let snapshots = scope.snapshots(&session)?;
    let state = history
        .sessions
        .get_mut(&session.id.to_string())
        .ok_or_else(missing)?;
    let point = state.redo.last().ok_or_else(missing)?;
    if snapshots
        .iter()
        .map(|snapshot| snapshot.id)
        .collect::<BTreeSet<_>>()
        != state.known
        || !point.matches(&scope, &session, &snapshots)?
    {
        return Err(missing());
    }
    scope.verify_snapshots(&session, &snapshots)?;
    scope.manager.restore_record(&point.snapshot).await?;

    let point = state.redo.pop().ok_or_else(missing)?;
    if !state.undo.contains(&point.undo_snapshot_id) {
        state.undo.push(point.undo_snapshot_id);
    }
    state.last_undone = None;
    let outcome = HistoryOutcome {
        session_id: session.id,
        snapshot_id: point.snapshot.id,
        restored_files: point.snapshot.files,
        undo_available: state.undo.len(),
        redo_available: state.redo.len(),
    };
    scope.verify_owner(&session)?;
    history.touch(session.id);
    save_history(&scope.manager, &state_path, &history)?;
    Ok(outcome)
}

impl RedoPoint {
    fn matches(
        &self,
        scope: &Scope,
        session: &SessionRecord,
        snapshots: &[SnapshotRecord],
    ) -> Result<bool, RuntimeError> {
        let Some(source) = snapshots.iter().find(|row| row.id == self.undo_snapshot_id) else {
            return Ok(false);
        };
        let point = &self.snapshot;
        let paths = source.files.iter().collect::<BTreeSet<_>>();
        Ok(source.session_id == session.id
            && point.session_id == session.id
            && point.message_id == source.message_id
            && point.files.len() == source.files.len()
            && paths.len() == source.files.len()
            && paths == point.files.iter().collect()
            && self
                .origin
                .as_ref()
                .is_none_or(|origin| *origin == Origin::new(session, source))
            && scope
                .repository
                .get_snapshot(point.id)
                .map_err(|_| unavailable())?
                .is_none())
    }
}

/// CLI and the legacy direct undo must admit the same database and owner.
/// The manager only uses its path to exclude storage from file swaps.
struct Scope {
    repository: SqliteRepository,
    manager: GitSnapshotManager,
    workspace: String,
    root: file::Stamp,
    database: file::Stamp,
}

fn unavailable() -> RuntimeError {
    StorageError::Io(std::io::Error::other(
        super::session::history_unavailable().to_string(),
    ))
    .into()
}

impl Scope {
    fn open(workspace_root: &Path) -> Result<Option<Self>, RuntimeError> {
        let root = canonicalize_workspace(workspace_root)?;
        let workspace = opencode_core::normalize_path(&root);
        // A lossy conversion or a literal Unix backslash could otherwise
        // authorize a different directory with the same normalized key.
        if Path::new(&workspace) != root {
            return Err(unavailable());
        }
        let paths = config_paths(&root)?;
        let db = super::session::history_path(&paths).map_err(|_| unavailable())?;
        let before = file::stamp(&db, false).ok();
        let Some(repository) = SqliteRepository::open_existing(&db).map_err(|_| unavailable())?
        else {
            return Ok(None);
        };
        let root_identity = file::stamp(&root, true).map_err(|_| unavailable())?;
        let scope = Self {
            repository,
            manager: GitSnapshotManager::with_default_state_dir(root, db)?,
            workspace,
            root: root_identity,
            database: before.ok_or_else(unavailable)?,
        };
        scope.verify_paths()?;
        Ok(Some(scope))
    }

    fn verify_paths(&self) -> Result<(), RuntimeError> {
        self.manager.verify_history_state()?;
        let root = self.manager.canonical_workspace_root();
        if opencode_core::normalize_path(&canonicalize_workspace(root)?) != self.workspace
            || !file::stamp(root, true).is_ok_and(|stamp| stamp.same_object(self.root))
            || !file::stamp(self.manager.db_path(), false)
                .is_ok_and(|stamp| stamp.same_object(self.database))
        {
            return Err(unavailable());
        }
        Ok(())
    }

    fn session(&self, id: Uuid) -> Result<SessionRecord, RuntimeError> {
        self.repository
            .get_session(id)
            .map_err(|_| unavailable())?
            .filter(|row| row.id == id && row.workspace_path == self.workspace)
            .ok_or(RuntimeError::SessionNotFound(id))
    }

    fn sessions(&self) -> Result<Vec<SessionRecord>, RuntimeError> {
        self.repository
            .list_sessions_for_workspace(&self.workspace, None)
            .map_err(|_| unavailable())
    }

    fn verify_owner(&self, expected: &SessionRecord) -> Result<(), RuntimeError> {
        self.verify_paths()?;
        if self.session(expected.id)?.created_at != expected.created_at {
            return Err(unavailable());
        }
        Ok(())
    }

    fn latest(&self, session: &SessionRecord) -> Result<Option<SnapshotRecord>, RuntimeError> {
        self.repository
            .latest_snapshot(session.id)
            .map_err(|_| unavailable())
    }

    fn for_undo(
        root: &Path,
        requested: Option<Uuid>,
    ) -> Result<(Self, SessionRecord, SnapshotRecord), RuntimeError> {
        let scope = Self::open(root)?.ok_or_else(|| {
            requested.map_or(RuntimeError::NoSnapshots, RuntimeError::SessionNotFound)
        })?;
        if let Some(id) = requested {
            let session = scope.session(id)?;
            let latest = scope
                .latest(&session)?
                .ok_or(RuntimeError::NoSnapshot(id))?;
            return Ok((scope, session, latest));
        }
        for session in scope.sessions()? {
            if let Some(latest) = scope.latest(&session)? {
                return Ok((scope, session, latest));
            }
        }
        Err(RuntimeError::NoSnapshots)
    }

    fn snapshots(&self, session: &SessionRecord) -> Result<Vec<SnapshotRecord>, RuntimeError> {
        self.verify_owner(session)?;
        let mut snapshots = self
            .repository
            .list_snapshots(session.id)
            .map_err(|_| unavailable())?;
        snapshots.reverse();
        Ok(snapshots)
    }

    fn verify_snapshots(
        &self,
        session: &SessionRecord,
        expected: &[SnapshotRecord],
    ) -> Result<(), RuntimeError> {
        if self.snapshots(session)? != expected {
            return Err(unavailable());
        }
        Ok(())
    }
}

pub(crate) async fn restore_latest(
    root: &Path,
    requested: Option<Uuid>,
) -> Result<SnapshotRecord, RuntimeError> {
    let (scope, session, snapshot) = Scope::for_undo(root, requested)?;
    scope.verify_owner(&session)?;
    if scope.latest(&session)?.as_ref() != Some(&snapshot) {
        return Err(unavailable());
    }
    scope.manager.restore_record(&snapshot).await?;
    scope.verify_owner(&session)?;
    Ok(snapshot)
}

impl HistoryFile {
    fn touch(&mut self, session_id: Uuid) {
        self.next_seq = self.next_seq.saturating_add(1);
        self.sessions
            .entry(session_id.to_string())
            .or_default()
            .touched = self.next_seq;
    }
}

fn history_path(manager: &GitSnapshotManager) -> Result<PathBuf, HistoryError> {
    let hash = workspace_hash(manager.canonical_workspace_root());
    // The manager chooses the profile-specific parent of snapshots/<hash>.
    let snapshots_dir = manager.git_dir();
    let state_dir = snapshots_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| {
            HistoryError::HistoryFile(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "cannot locate the snapshot state directory",
            ))
        })?;
    Ok(state_dir.join("cli-history").join(format!("{hash}.json")))
}

// Long-running installations may have legacy, best-effort sidecars.
// New, private profiles never follow an alias or silently reset damaged
// rollback state. All named reads must match the admitted manager.
const MAX_PRIVATE_HISTORY: u64 = 32 * 1024 * 1024;

fn read_private_history(
    manager: &GitSnapshotManager,
    path: &Path,
) -> Result<Option<Vec<u8>>, HistoryError> {
    manager.verify_history_state()?;
    if history_path(manager)? != path {
        return Err(unavailable().into());
    }
    let bytes = crate::tui::read_private_preference(path, MAX_PRIVATE_HISTORY)
        .map_err(|_| unavailable())?;
    manager.verify_history_state()?;
    Ok(bytes)
}

fn load_history(manager: &GitSnapshotManager, path: &Path) -> Result<HistoryFile, HistoryError> {
    let named = manager.named_state_directory().is_some();
    let source = if named {
        read_private_history(manager, path)?
    } else {
        std::fs::read(path).ok()
    };
    let Some(bytes) = source else {
        return Ok(HistoryFile::default());
    };
    match serde_json::from_slice::<HistoryFile>(&bytes) {
        Ok(file) if file.version == HISTORY_VERSION => Ok(file),
        _ if named => Err(unavailable().into()),
        _ => Ok(HistoryFile::default()),
    }
}

fn save_history(
    manager: &GitSnapshotManager,
    path: &Path,
    history: &HistoryFile,
) -> Result<(), HistoryError> {
    let named = manager.named_state_directory().is_some();
    if named {
        read_private_history(manager, path)?;
    }
    let parent = path.parent().ok_or_else(|| {
        HistoryError::HistoryFile(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the CLI undo history path has no parent directory",
        ))
    })?;
    std::fs::create_dir_all(parent).map_err(HistoryError::HistoryFile)?;
    let mut payload = serde_json::to_vec_pretty(history)?;
    payload.push(b'\n');
    if named && payload.len() as u64 > MAX_PRIVATE_HISTORY {
        return Err(unavailable().into());
    }
    let temp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("history"),
        Uuid::new_v4()
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        if named && manager.verify_history_state().is_err() {
            return Err(std::io::Error::other("The selected history changed."));
        }
        std::fs::rename(&temp, path)
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(HistoryError::HistoryFile(error));
    }
    Ok(())
}

/// Reconcile one session's persisted stack with the current snapshot rows.
///
/// Mirrors the T58 in-memory rules: first use seeds the undo stack with every
/// persisted snapshot; new rows clear redo and extend the undo branch; deleted
/// rows rebuild the undo stack. Redo points are cleared whenever the persisted
/// rows changed (a new edit invalidates redo).
fn sync_state(state: &mut SessionState, snapshots: &[SnapshotRecord]) {
    let db_ids: BTreeSet<Uuid> = snapshots.iter().map(|snapshot| snapshot.id).collect();
    if !state.initialized {
        state.initialized = true;
        state.undo = snapshots.iter().map(|snapshot| snapshot.id).collect();
        state.known = db_ids;
        state.redo.clear();
        state.last_undone = None;
        return;
    }
    if db_ids == state.known {
        return;
    }
    let removed = state.known.iter().any(|known| !db_ids.contains(known));
    state.redo.clear();
    if removed {
        state.undo = snapshots.iter().map(|snapshot| snapshot.id).collect();
        state.last_undone = None;
    } else {
        for snapshot in snapshots {
            if !state.known.contains(&snapshot.id) {
                state.undo.push(snapshot.id);
            }
        }
    }
    state.known = db_ids;
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn private_rollback_sidecars_stay_separate_and_reject_redirects_or_damage() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("work");
        std::fs::create_dir(&workspace).unwrap();
        let manager = |profile: &str| {
            let db = temp
                .path()
                .join("data/opencode-rs/history")
                .join(format!("{profile}.db"));
            let repo = SqliteRepository::open_history(&db).unwrap();
            let manager =
                GitSnapshotManager::new(workspace.clone(), temp.path().join("state"), db).unwrap();
            assert!(manager.history_matches(&repo));
            manager.prepare_history_state().unwrap();
            manager
        };
        let a = manager("alpha");
        let b = manager("beta");
        let history = history_path(&a).unwrap();
        let other = history_path(&b).unwrap();
        assert_ne!(history, other);
        let mut record = HistoryFile::default();
        let id = Uuid::new_v4();
        record.sessions.entry(id.to_string()).or_default();
        save_history(&a, &history, &record).unwrap();
        assert!(load_history(&a, &history)
            .unwrap()
            .sessions
            .contains_key(&id.to_string()));
        assert!(load_history(&b, &other).unwrap().sessions.is_empty());
        assert!(load_history(&b, &history).is_err());
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        std::fs::hard_link(&history, &other).unwrap();
        assert!(load_history(&b, &other).is_err());
        assert!(save_history(&b, &other, &record).is_err());
        std::fs::remove_file(&other).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&history, &other).unwrap();
            assert!(load_history(&b, &other).is_err());
            assert!(save_history(&b, &other, &record).is_err());
            std::fs::remove_file(&other).unwrap();
        }
        std::fs::write(&history, b"{incomplete").unwrap();
        assert!(load_history(&a, &history).is_err());
    }
}
