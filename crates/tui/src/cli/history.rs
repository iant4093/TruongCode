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
//! * **Redo** restores the newest redo point through the real
//!   [`GitSnapshotManager::restore`] path. Because `restore` resolves persisted
//!   rows or the in-process ephemeral table, the sidecar record is inserted as
//!   a temporary `snapshots` row for the duration of the restore and deleted
//!   again immediately afterwards (normally leaving exactly the original rows).
//!   The paired persisted snapshot is pushed back onto the undo stack so
//!   undo → redo → undo cycles keep working.
//! * **Bounds / invalidation** — at most [`MAX_REDO_POINTS`] redo points are
//!   kept per session. A new persisted snapshot row (a new agent edit/turn)
//!   clears the redo stack and is appended to the current undo branch; deleted
//!   rows (rewind/delete) rebuild the undo stack from the database. This is the
//!   persisted counterpart of the T58 in-memory rules.
//! * **Session choice** — `--session <uuid>` selects one session. Without it,
//!   `undo` picks the most recently updated session that has a snapshot (the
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

use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_integrations::config::ConfigError;
use opencode_storage::repository::{SessionRecord, SqliteRepository, StorageError};
use opencode_storage::snapshots::{workspace_hash, GitSnapshotManager};

use crate::runtime::{canonicalize_workspace, config_paths, database_path, RuntimeError};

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
    let mut scope = Scope::open(workspace_root)?;
    let session = resolve_session_for_undo(&scope, requested)?;
    let snapshots = snapshots_oldest_first(&scope.repository, session.id)?;
    if snapshots.is_empty() {
        return Err(match requested {
            Some(id) => HistoryError::NoSnapshot(id),
            None => HistoryError::NoSnapshots,
        });
    }
    let by_id: BTreeMap<Uuid, SnapshotRecord> = snapshots
        .iter()
        .cloned()
        .map(|snapshot| (snapshot.id, snapshot))
        .collect();

    let key = session.id.to_string();
    let state = scope.history.sessions.entry(key).or_default();
    sync_state(state, &snapshots);

    let outcome = if let Some(target) = state.undo.last().copied() {
        let target = by_id
            .get(&target)
            .cloned()
            .ok_or(HistoryError::NoSnapshot(session.id))?;
        // Capture the pre-undo workspace state for the restored snapshot's
        // file scope as a real hidden-Git tree. It is registered in the
        // manager's in-process ephemeral table only to obtain its record; the
        // durable copy lives in the sidecar below.
        let paths: Vec<PathBuf> = target.files.iter().map(PathBuf::from).collect();
        let point = scope
            .manager
            .snapshot_ephemeral(session.id, target.message_id, &paths)
            .await?;
        if let Err(error) = scope.manager.restore(target.id).await {
            scope.manager.forget_ephemeral(point.id);
            return Err(error.into());
        }
        state.undo.retain(|id| *id != target.id);
        state.redo.push(RedoPoint {
            snapshot: point,
            undo_snapshot_id: target.id,
        });
        while state.redo.len() > MAX_REDO_POINTS {
            let evicted = state.redo.remove(0);
            scope.manager.forget_ephemeral(evicted.snapshot.id);
        }
        state.last_undone = Some(target.id);
        HistoryOutcome {
            session_id: session.id,
            snapshot_id: target.id,
            restored_files: target.files,
            undo_available: state.undo.len(),
            redo_available: state.redo.len(),
        }
    } else if let Some(last) = state.last_undone.filter(|last| by_id.contains_key(last)) {
        // Bottom of the stack: re-restore the snapshot that produced the
        // current oldest state (T58 idempotent repeat-undo behavior).
        let last = by_id
            .get(&last)
            .cloned()
            .ok_or(HistoryError::NoSnapshot(session.id))?;
        scope.manager.restore(last.id).await?;
        HistoryOutcome {
            session_id: session.id,
            snapshot_id: last.id,
            restored_files: last.files,
            undo_available: state.undo.len(),
            redo_available: state.redo.len(),
        }
    } else {
        return Err(match requested {
            Some(id) => HistoryError::NoSnapshot(id),
            None => HistoryError::NoSnapshots,
        });
    };

    scope.touch(session.id)?;
    scope.save()?;
    Ok(outcome)
}

/// Redo the newest redo point of a session.
///
/// With `requested = None`, picks the session whose redo stack was touched most
/// recently (after reconciling every session against the persisted rows).
pub async fn redo(
    workspace_root: &Path,
    requested: Option<Uuid>,
) -> Result<HistoryOutcome, HistoryError> {
    let mut scope = Scope::open(workspace_root)?;

    let session = match requested {
        Some(id) => {
            let session = scope
                .repository
                .get_session(id)?
                .ok_or(HistoryError::SessionNotFound(id))?;
            let snapshots = snapshots_oldest_first(&scope.repository, session.id)?;
            let state = scope
                .history
                .sessions
                .entry(session.id.to_string())
                .or_default();
            sync_state(state, &snapshots);
            if state.redo.is_empty() {
                scope.save()?;
                return Err(HistoryError::NothingToRedoFor(id));
            }
            session
        }
        None => match choose_redo_session(&mut scope) {
            Ok(session) => session,
            Err(error) => {
                // Persist any stale redo stacks that the reconciliation cleared.
                scope.save()?;
                return Err(error);
            }
        },
    };

    let snapshots = snapshots_oldest_first(&scope.repository, session.id)?;
    let state = scope
        .history
        .sessions
        .entry(session.id.to_string())
        .or_default();
    sync_state(state, &snapshots);
    let point = state
        .redo
        .last()
        .cloned()
        .ok_or(HistoryError::NothingToRedo)?;

    restore_redo_point(&scope.repository, &scope.manager, &point.snapshot).await?;

    // Only mutate the persisted stack after a successful restore.
    let state = scope
        .history
        .sessions
        .entry(session.id.to_string())
        .or_default();
    state.redo.pop();
    if !state.undo.contains(&point.undo_snapshot_id) {
        state.undo.push(point.undo_snapshot_id);
    }
    state.last_undone = None;
    let outcome = HistoryOutcome {
        session_id: session.id,
        snapshot_id: point.snapshot.id,
        restored_files: point.snapshot.files.clone(),
        undo_available: state.undo.len(),
        redo_available: state.redo.len(),
    };
    scope.touch(session.id)?;
    scope.save()?;
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

struct Scope {
    repository: SqliteRepository,
    manager: GitSnapshotManager,
    history: HistoryFile,
    state_path: PathBuf,
}

impl Scope {
    fn open(workspace_root: &Path) -> Result<Self, HistoryError> {
        let workspace_root = canonicalize_workspace(workspace_root)?;
        let paths = config_paths(&workspace_root)?;
        let db_path = database_path(&paths);
        let repository = SqliteRepository::open(&db_path)?;
        let manager =
            GitSnapshotManager::with_default_state_dir(workspace_root.clone(), db_path.clone())?;
        let state_path = history_path(&manager)?;
        let history = load_history(&state_path);
        Ok(Self {
            repository,
            manager,
            history,
            state_path,
        })
    }

    fn touch(&mut self, session_id: Uuid) -> Result<(), HistoryError> {
        self.history.next_seq = self.history.next_seq.saturating_add(1);
        let touched = self.history.next_seq;
        let state = self
            .history
            .sessions
            .entry(session_id.to_string())
            .or_default();
        state.touched = touched;
        Ok(())
    }

    fn save(&self) -> Result<(), HistoryError> {
        save_history(&self.state_path, &self.history)
    }
}

fn history_path(manager: &GitSnapshotManager) -> Result<PathBuf, HistoryError> {
    let hash = workspace_hash(manager.canonical_workspace_root());
    // git_dir = <state_root>/opencode-rs/snapshots/<hash>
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

fn load_history(path: &Path) -> HistoryFile {
    let Ok(bytes) = std::fs::read(path) else {
        return HistoryFile::default();
    };
    match serde_json::from_slice::<HistoryFile>(&bytes) {
        Ok(file) if file.version == HISTORY_VERSION => file,
        _ => HistoryFile::default(),
    }
}

fn save_history(path: &Path, history: &HistoryFile) -> Result<(), HistoryError> {
    let parent = path.parent().ok_or_else(|| {
        HistoryError::HistoryFile(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the CLI undo history path has no parent directory",
        ))
    })?;
    std::fs::create_dir_all(parent).map_err(HistoryError::HistoryFile)?;
    let mut payload = serde_json::to_vec_pretty(history)?;
    payload.push(b'\n');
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
        std::fs::rename(&temp, path)
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(HistoryError::HistoryFile(error));
    }
    Ok(())
}

fn snapshots_oldest_first(
    repository: &SqliteRepository,
    session_id: Uuid,
) -> Result<Vec<SnapshotRecord>, StorageError> {
    let mut snapshots = repository.list_snapshots(session_id)?;
    snapshots.reverse();
    Ok(snapshots)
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

fn resolve_session_for_undo(
    scope: &Scope,
    requested: Option<Uuid>,
) -> Result<SessionRecord, HistoryError> {
    match requested {
        Some(id) => scope
            .repository
            .get_session(id)?
            .ok_or(HistoryError::SessionNotFound(id)),
        None => {
            for session in scope.repository.list_sessions()? {
                if scope.repository.latest_snapshot(session.id)?.is_some() {
                    return Ok(session);
                }
            }
            Err(HistoryError::NoSnapshots)
        }
    }
}

/// Pick the session whose redo stack was touched most recently, reconciling
/// every session against the persisted rows first (so stale redo stacks are
/// cleared and saved).
fn choose_redo_session(scope: &mut Scope) -> Result<SessionRecord, HistoryError> {
    let sessions = scope.repository.list_sessions()?;
    let mut candidates: Vec<(u64, i64, i64, Uuid, SessionRecord)> = Vec::new();
    for session in &sessions {
        let snapshots = snapshots_oldest_first(&scope.repository, session.id)?;
        let state = scope
            .history
            .sessions
            .entry(session.id.to_string())
            .or_default();
        sync_state(state, &snapshots);
        if !state.redo.is_empty() {
            candidates.push((
                state.touched,
                session.updated_at,
                session.created_at,
                session.id,
                session.clone(),
            ));
        }
    }
    candidates.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| right.2.cmp(&left.2))
            .then_with(|| left.3.cmp(&right.3))
    });
    candidates
        .into_iter()
        .next()
        .map(|(_, _, _, _, session)| session)
        .ok_or(HistoryError::NothingToRedo)
}

/// Restore a hidden-Git redo point through the real snapshot restore path.
///
/// `GitSnapshotManager::restore` resolves persisted rows or the in-process
/// ephemeral table. A fresh CLI process has neither for an on-disk redo point,
/// so the record is inserted as a temporary `snapshots` row, restored, and
/// deleted again immediately. The row never remains after a successful redo;
/// the check-before-insert also makes a retry after a partial failure safe.
async fn restore_redo_point(
    repository: &SqliteRepository,
    manager: &GitSnapshotManager,
    record: &SnapshotRecord,
) -> Result<(), HistoryError> {
    let inserted = if repository.get_snapshot(record.id)?.is_none() {
        repository.insert_snapshot(record)?;
        true
    } else {
        false
    };
    let restore_result = manager.restore(record.id).await;
    let delete_result = if inserted {
        repository.delete_snapshot(record.id)
    } else {
        Ok(false)
    };
    match (restore_result, delete_result) {
        (Ok(()), Ok(_)) => Ok(()),
        (Err(error), _) => Err(error.into()),
        (Ok(()), Err(error)) => Err(HistoryError::HistoryFile(std::io::Error::other(format!(
            "the workspace was redone, but the temporary snapshot record could not be removed: {error}"
        )))),
    }
}
