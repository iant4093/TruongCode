//! Per-session snapshot undo/redo history (T58).
//!
//! Before T58 `/undo` always restored the newest snapshot row and repeated
//! undos were idempotent. This module turns the existing hidden-Git snapshots
//! into a real, bounded undo/redo stack while keeping the persisted schema
//! untouched:
//!
//! * **Undo** restores the newest still-undoable snapshot of the session
//!   (oldest first in the stack; the most recent edit is undone first). The
//!   pre-undo workspace state for the restored snapshot's file scope is
//!   captured first as a **redo point** — a real hidden-Git tree produced by
//!   [`GitSnapshotManager::snapshot_ephemeral`], held in memory only (no
//!   `snapshots` row, so Review baselines, rewind planning, exports and the
//!   snapshot table are not polluted). Undo at the oldest snapshot re-restores
//!   that snapshot idempotently, preserving the pre-T58 repeat-undo behavior.
//! * **Redo** pops the newest redo point, restores it, and pushes the paired
//!   persisted snapshot back onto the undo stack, so undo → redo → undo →
//!   redo cycles keep working across multiple snapshots.
//! * **Bounds / invalidation** — at most [`MAX_REDO_POINTS`] redo points are
//!   kept per session. A new agent edit/turn invalidates redo: callers clear it
//!   synchronously with [`SnapshotHistory::invalidate_redo`] when a turn is
//!   accepted, and any newly persisted snapshot row is detected on the next
//!   undo/redo and appended to the current undo branch while redo is cleared.
//!   Deleted snapshot rows (rewind/delete) rebuild the undo stack from the
//!   database.
//! * **Scope** — the history lives on the runtime (`Runtime::snapshot_history`):
//!   it is per session inside one runtime, survives session switches,
//!   and is dropped/cleared on workspace switch, shutdown or process restart.
//!   Redo stacks are intentionally in-memory; undo itself remains durable
//!   because it is backed by the persisted `snapshots` rows.
//!
//! The history never touches the workspace's own `.git`: every capture and
//! restore goes through [`GitSnapshotManager`] and inherits its symlink-safe
//! restore rules.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use uuid::Uuid;

use opencode_core::snapshot::{SnapshotError, SnapshotRecord};

mod identity;

use crate::repository::{SqliteRepository, StorageError};
use crate::snapshots::GitSnapshotManager;

/// Maximum number of redo points kept per session.
pub const MAX_REDO_POINTS: usize = 10;

/// Typed failure of one undo/redo step.
#[derive(Debug, thiserror::Error)]
pub enum SnapshotHistoryError {
    /// No persisted snapshot (nor an idempotent bottom state) is available.
    #[error("nothing to undo for this session yet — run a turn that edits a file first")]
    NothingToUndo,
    /// The redo stack is empty (or was invalidated by a new edit/turn).
    #[error("Nothing to redo.")]
    NothingToRedo,
    /// Reading the `snapshots` table failed.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// Capturing or restoring the hidden-Git tree failed.
    #[error(transparent)]
    Snapshot(#[from] SnapshotError),
}

/// Result of one undo or redo step, including the remaining stack depths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotStepOutcome {
    /// Snapshot that was restored (persisted id for undo, redo-point id for
    /// redo — redo-point ids are ephemeral and never appear in the database).
    pub snapshot_id: Uuid,
    /// Workspace-relative files recorded in the restored snapshot.
    pub restored_files: Vec<String>,
    /// Persisted snapshots still available to undo.
    pub undo_available: usize,
    /// Redo points still available to redo.
    pub redo_available: usize,
}

/// One undo/redo redo point: the pre-undo workspace state plus the persisted
/// snapshot that undo restored.
#[derive(Debug, Clone)]
struct RedoPoint {
    /// In-memory hidden-Git capture of the workspace before the undo.
    point: SnapshotRecord,
    /// Persisted snapshot restored by the undo; pushed back onto the undo stack
    /// when the redo point is restored.
    undo: SnapshotRecord,
}

/// In-memory state for one session.
#[derive(Default)]
struct SessionHistory {
    /// Session identity at the first successful load, independent of title
    /// and model changes.
    owner: Option<identity::Owner>,
    /// Persisted snapshot rows observed at the last sync (including snapshots
    /// that have since been undone or evicted from the bounded redo stack).
    known: HashSet<Uuid>,
    /// Persisted snapshots available to undo, oldest first (newest last).
    undo: Vec<SnapshotRecord>,
    /// Redo points, oldest first (newest last, popped LIFO).
    redo: Vec<RedoPoint>,
    /// Persisted snapshot restored by the last undo; used for the idempotent
    /// bottom-of-stack undo that preserves pre-T58 repeat-undo behavior.
    last_undone: Option<SnapshotRecord>,
}

/// Cheaply cloneable undo/redo coordinator shared by the TUI and desktop hosts.
///
/// Operations are serialized through `op_lock`; state mutation uses a short
/// std mutex that is never held across an `.await`, which also lets callers
/// invalidate redo synchronously when a new turn is accepted.
#[derive(Clone, Default)]
pub struct SnapshotHistory {
    inner: Arc<Mutex<HashMap<Uuid, SessionHistory>>>,
    op_lock: Arc<tokio::sync::Mutex<()>>,
}

impl SnapshotHistory {
    /// Create an empty history with the default redo bound.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_history(&self) -> MutexGuard<'_, HashMap<Uuid, SessionHistory>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn review(
        &self,
        repository: &SqliteRepository,
        manager: &GitSnapshotManager,
        requested: Uuid,
    ) -> Result<(crate::worker_edits::Scope, identity::Review), SnapshotHistoryError> {
        if !manager.history_attached(&*repository.lock().map_err(|_| identity::changed())?) {
            return Err(identity::changed().into());
        }
        let scope =
            crate::worker_edits::scope(repository, requested).map_err(|_| identity::changed())?;
        let review = identity::Review::open(repository, manager, requested, scope.owner)
            .inspect_err(|_| self.invalidate_redo(manager, scope.owner))?;
        let mut guard = self.lock_history();
        let state = guard.entry(scope.owner).or_default();
        sync_history(state, &review, manager)?;
        Ok((scope, review))
    }

    /// Undo the newest still-undoable snapshot of `session_id`, capturing the
    /// pre-undo workspace state as a redo point.
    ///
    /// The capture is scoped to the restored snapshot's recorded `files`, which
    /// is exactly the set of paths undo touches. On any capture failure the
    /// stacks are left unchanged; on a restore failure the captured redo point
    /// is discarded and the stack state is preserved.
    pub async fn undo(
        &self,
        repository: &SqliteRepository,
        manager: &GitSnapshotManager,
        session_id: Uuid,
    ) -> Result<SnapshotStepOutcome, SnapshotHistoryError> {
        let _operation = self.op_lock.lock().await;
        let (scope, review) = self.review(repository, manager, session_id)?;
        let session_id = scope.owner;

        // Sync and choose the target without holding the state lock across I/O.
        let (target, idempotent) = {
            let mut guard = self.lock_history();
            let state = guard.entry(session_id).or_default();
            match state.undo.last().cloned() {
                Some(target) => (Some(target), None),
                None => (
                    None,
                    state
                        .last_undone
                        .clone()
                        .filter(|last| state.known.contains(&last.id)),
                ),
            }
        };

        if let Some(next) = target.as_ref().or(idempotent.as_ref()) {
            if !scope.allows(next.id) {
                return Err(SnapshotHistoryError::NothingToUndo);
            }
        }
        if let Some(last) = idempotent {
            // Bottom of the stack: re-restore the snapshot that produced the
            // current oldest state (pre-T58 idempotent repeat-undo behavior).
            review.restore(repository, manager, &last, None).await?;
            let undo_available = self
                .lock_history()
                .get(&session_id)
                .map(|state| state.undo.len())
                .unwrap_or(0);
            let redo_available = self
                .lock_history()
                .get(&session_id)
                .map(|state| state.redo.len())
                .unwrap_or(0);
            return Ok(SnapshotStepOutcome {
                snapshot_id: last.id,
                restored_files: last.files,
                undo_available,
                redo_available,
            });
        }

        let Some(target) = target else {
            return Err(SnapshotHistoryError::NothingToUndo);
        };

        let paths: Vec<PathBuf> = target.files.iter().map(PathBuf::from).collect();
        let point = manager
            .snapshot_ephemeral(session_id, target.message_id, &paths)
            .await?;
        if let Err(error) = review.restore(repository, manager, &target, None).await {
            manager.forget_ephemeral(point.id);
            return Err(error.into());
        }

        let mut evicted: Vec<Uuid> = Vec::new();
        let outcome = {
            let mut guard = self.lock_history();
            let state = guard.entry(session_id).or_default();
            state.undo.retain(|snapshot| snapshot.id != target.id);
            state.redo.push(RedoPoint {
                point: point.clone(),
                undo: target.clone(),
            });
            while state.redo.len() > MAX_REDO_POINTS {
                if let Some(oldest) = state.redo.first() {
                    evicted.push(oldest.point.id);
                }
                state.redo.remove(0);
            }
            state.last_undone = Some(target.clone());
            SnapshotStepOutcome {
                snapshot_id: target.id,
                restored_files: target.files,
                undo_available: state.undo.len(),
                redo_available: state.redo.len(),
            }
        };
        for id in evicted {
            manager.forget_ephemeral(id);
        }
        Ok(outcome)
    }

    /// Redo the newest redo point of `session_id`, pushing the paired persisted
    /// snapshot back onto the undo stack.
    ///
    /// A restore failure keeps the redo point on the stack. The consumed redo
    /// point is forgotten from memory after a successful restore.
    pub async fn redo(
        &self,
        repository: &SqliteRepository,
        manager: &GitSnapshotManager,
        session_id: Uuid,
    ) -> Result<SnapshotStepOutcome, SnapshotHistoryError> {
        let _operation = self.op_lock.lock().await;
        let (scope, review) = self.review(repository, manager, session_id)?;
        let session_id = scope.owner;

        let point = {
            let mut guard = self.lock_history();
            let state = guard.entry(session_id).or_default();
            if state
                .redo
                .last()
                .is_some_and(|next| !scope.allows(next.undo.id))
            {
                return Err(SnapshotHistoryError::NothingToRedo);
            }
            let Some(point) = state.redo.last().cloned() else {
                return Err(SnapshotHistoryError::NothingToRedo);
            };
            point
        };

        // Leave the point available on ordinary restore errors, and never
        // put a concurrently invalidated point back on the stack.
        review
            .restore(repository, manager, &point.undo, Some(&point.point))
            .await?;
        manager.forget_ephemeral(point.point.id);

        let outcome = {
            let mut guard = self.lock_history();
            let state = guard.entry(session_id).or_default();
            if state
                .redo
                .last()
                .is_some_and(|last| last.point.id == point.point.id)
            {
                state.redo.pop();
            }
            state.undo.push(point.undo.clone());
            state.last_undone = None;
            SnapshotStepOutcome {
                snapshot_id: point.point.id,
                restored_files: point.point.files,
                undo_available: state.undo.len(),
                redo_available: state.redo.len(),
            }
        };
        Ok(outcome)
    }

    /// Clear the redo stack of `session_id` (new turn accepted / new edit).
    ///
    /// The undo stack is untouched: undoing still walks back through the
    /// snapshots of the current branch. Safe to call for unknown sessions.
    pub fn invalidate_redo(&self, manager: &GitSnapshotManager, session_id: Uuid) {
        let removed: Vec<Uuid> = {
            let mut guard = self.lock_history();
            match guard.get_mut(&session_id) {
                Some(state) => {
                    let ids = state.redo.iter().map(|point| point.point.id).collect();
                    state.redo.clear();
                    ids
                }
                None => Vec::new(),
            }
        };
        for id in removed {
            manager.forget_ephemeral(id);
        }
    }

    /// Drop every redo point and all tracked state for `session_id`.
    ///
    /// Called when a session is deleted, forked (the new session starts
    /// clean), rewound or otherwise rewritten outside the undo/redo flow.
    pub fn clear_session(&self, manager: &GitSnapshotManager, session_id: Uuid) {
        let removed: Vec<Uuid> = {
            let mut guard = self.lock_history();
            guard
                .remove(&session_id)
                .map(|state| state.redo.iter().map(|point| point.point.id).collect())
                .unwrap_or_default()
        };
        for id in removed {
            manager.forget_ephemeral(id);
        }
    }

    /// Drop every session's history and all in-memory redo points.
    pub fn clear_all(&self, manager: &GitSnapshotManager) {
        let removed: Vec<Uuid> = {
            let mut guard = self.lock_history();
            guard
                .drain()
                .flat_map(|(_, state)| state.redo.into_iter().map(|point| point.point.id))
                .collect()
        };
        for id in removed {
            manager.forget_ephemeral(id);
        }
    }

    /// Number of redo points currently available for `session_id`.
    pub fn redo_len(&self, session_id: Uuid) -> usize {
        self.lock_history()
            .get(&session_id)
            .map(|state| state.redo.len())
            .unwrap_or(0)
    }
}

/// Reconcile the in-memory branch with the current persisted snapshot rows.
///
/// * First use: the undo stack is every persisted snapshot, oldest first.
/// * New rows only (agent edits/turns): redo is cleared and the new snapshots
///   are appended to the current undo branch, so undo walks back through the
///   edits that actually happened on this branch.
/// * Any deleted row (rewind/delete): the undo stack is rebuilt from the
///   database and redo is cleared.
fn sync_history(
    state: &mut SessionHistory,
    review: &identity::Review,
    manager: &GitSnapshotManager,
) -> Result<(), SnapshotError> {
    let snapshots = &review.records;
    let current: HashMap<_, _> = snapshots.iter().map(|row| (row.id, row)).collect();
    let mut cached = state
        .undo
        .iter()
        .chain(state.last_undone.iter())
        .chain(state.redo.iter().map(|point| &point.undo));
    // Deletions are a legitimate rewind. Reusing a reviewed id for
    // different paths, owner or content must never retarget a restore.
    if current.len() != snapshots.len()
        || state
            .owner
            .as_ref()
            .is_some_and(|owner| owner != &review.owner)
        || cached.any(|known| current.get(&known.id).is_some_and(|row| *row != known))
    {
        for point in state.redo.drain(..) {
            manager.forget_ephemeral(point.point.id);
        }
        return Err(identity::changed());
    }
    let db_ids: HashSet<Uuid> = current.into_keys().collect();
    if state.owner.is_none() {
        state.owner = Some(review.owner.clone());
        state.undo = snapshots.clone();
        state.known = db_ids;
        return Ok(());
    }
    if db_ids == state.known {
        return Ok(());
    }
    let removed = state.known.iter().any(|known| !db_ids.contains(known));
    let forgotten: Vec<Uuid> = state.redo.iter().map(|point| point.point.id).collect();
    state.redo.clear();
    for id in forgotten {
        manager.forget_ephemeral(id);
    }
    if removed {
        state.undo = snapshots.to_vec();
        state.last_undone = None;
    } else {
        for snapshot in snapshots {
            if !state.known.contains(&snapshot.id) {
                state.undo.push(snapshot.clone());
            }
        }
    }
    state.known = db_ids;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::{Path, PathBuf};

    use tempfile::TempDir;

    use crate::repository::NewSession;
    use opencode_core::snapshot::SnapshotManager;

    struct Fixture {
        lab: TempDir,
        workspace: PathBuf,
        repository: SqliteRepository,
        manager: GitSnapshotManager,
        history: SnapshotHistory,
        session_id: Uuid,
        message_id: Uuid,
    }

    impl Fixture {
        fn new() -> Self {
            let lab = tempfile::tempdir().expect("temp lab");
            let workspace = lab.path().join("workspace");
            fs::create_dir_all(&workspace).expect("workspace");
            let state_root = lab.path().join("state");
            let db_path = lab.path().join("opencode.db");
            let repository = SqliteRepository::open(&db_path).expect("repository");
            let manager = GitSnapshotManager::new(workspace.clone(), state_root, db_path)
                .expect("snapshot manager");
            let session = repository
                .create_session(
                    &NewSession::new(workspace.to_string_lossy(), "test-model")
                        .with_title("redo fixture"),
                )
                .expect("session");
            Self {
                lab,
                workspace,
                repository,
                manager,
                history: SnapshotHistory::new(),
                session_id: session.id,
                message_id: Uuid::new_v4(),
            }
        }

        fn seed(&self, relative: &str, content: &str) {
            let path = self.workspace.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("parent dirs");
            }
            fs::write(&path, content).expect("seed file");
        }

        fn read(&self, relative: &str) -> String {
            fs::read_to_string(self.workspace.join(relative)).expect("read file")
        }

        /// Mimic the write/edit tools: snapshot the path, then mutate it.
        async fn edit(&self, relative: &str, content: &str) -> SnapshotRecord {
            let path = PathBuf::from(relative);
            let record = self
                .manager
                .snapshot(
                    self.session_id,
                    self.message_id,
                    std::slice::from_ref(&path),
                )
                .await
                .expect("pre-edit snapshot");
            self.seed(relative, content);
            record
        }

        async fn undo(&self) -> Result<SnapshotStepOutcome, SnapshotHistoryError> {
            self.history
                .undo(&self.repository, &self.manager, self.session_id)
                .await
        }

        async fn redo(&self) -> Result<SnapshotStepOutcome, SnapshotHistoryError> {
            self.history
                .redo(&self.repository, &self.manager, self.session_id)
                .await
        }

        fn snapshot_rows(&self) -> usize {
            self.repository
                .list_snapshots(self.session_id)
                .expect("list snapshots")
                .len()
        }
    }

    fn path_list(files: &[&str]) -> Vec<String> {
        files.iter().map(|file| (*file).to_owned()).collect()
    }

    #[tokio::test]
    async fn live_redo_never_uses_a_persisted_id_collision_or_a_forgotten_point() {
        let fixture = Fixture::new();
        fixture.seed("note.txt", "v1");
        fixture.edit("note.txt", "v2").await;
        fixture.undo().await.unwrap();
        let point = fixture.history.lock_history()[&fixture.session_id]
            .redo
            .last()
            .unwrap()
            .point
            .clone();
        let other = fixture
            .repository
            .create_session(&NewSession::new("other", "test-model"))
            .unwrap();
        let mut collision = point.clone();
        collision.session_id = other.id;
        fixture.repository.insert_snapshot(&collision).unwrap();
        assert!(fixture.redo().await.is_err());
        assert_eq!(fixture.read("note.txt"), "v1");
        assert_eq!(fixture.history.redo_len(fixture.session_id), 1);
        assert_eq!(fixture.manager.ephemeral_count(), 1);
        fixture.manager.forget_ephemeral(point.id);
        assert!(fixture.redo().await.is_err());
        assert_eq!(fixture.read("note.txt"), "v1");
        assert_eq!(
            fixture.repository.get_snapshot(point.id).unwrap(),
            Some(collision)
        );
    }

    #[tokio::test]
    async fn undo_captures_a_real_redo_point_and_redo_restores_the_pre_undo_state() {
        let fixture = Fixture::new();
        fixture.seed("note.txt", "v1\n");
        let first = fixture.edit("note.txt", "v2\n").await;
        assert_eq!(fixture.read("note.txt"), "v2\n");
        assert_eq!(fixture.snapshot_rows(), 1);

        let undone = fixture.undo().await.expect("undo");
        assert_eq!(undone.snapshot_id, first.id);
        assert_eq!(undone.restored_files, path_list(&["note.txt"]));
        assert_eq!((undone.undo_available, undone.redo_available), (0, 1));
        assert_eq!(fixture.read("note.txt"), "v1\n");
        // The redo point is a real hidden-Git tree, not a persisted snapshot row.
        assert_eq!(
            fixture.snapshot_rows(),
            1,
            "undo must not add snapshot rows"
        );
        assert_eq!(fixture.manager.ephemeral_count(), 1);
        assert!(!fixture.workspace.join(".git").exists());
        assert!(fixture.manager.git_dir().join("HEAD").is_file());

        let redone = fixture.redo().await.expect("redo");
        assert_eq!(redone.restored_files, path_list(&["note.txt"]));
        assert_ne!(redone.snapshot_id, first.id, "redo restores its own point");
        assert_eq!((redone.undo_available, redone.redo_available), (1, 0));
        assert_eq!(fixture.read("note.txt"), "v2\n");
        assert_eq!(
            fixture.snapshot_rows(),
            1,
            "redo must not add snapshot rows"
        );
        assert_eq!(
            fixture.manager.ephemeral_count(),
            0,
            "consumed point is gone"
        );
        assert!(!fixture.workspace.join(".git").exists());

        // The persisted row is still the pre-edit snapshot: Review/rewind and a
        // later restart keep seeing the real snapshot table only.
        let latest = fixture
            .repository
            .latest_snapshot(fixture.session_id)
            .expect("latest")
            .expect("row");
        assert_eq!(latest.id, first.id);
    }

    #[tokio::test]
    async fn undo_redo_undo_cycle_works_repeatedly() {
        let fixture = Fixture::new();
        fixture.seed("a.txt", "a0\n");
        let first = fixture.edit("a.txt", "a1\n").await;

        for cycle in 0..3 {
            let undone = fixture.undo().await.expect("undo");
            assert_eq!(undone.snapshot_id, first.id);
            assert_eq!(fixture.read("a.txt"), "a0\n", "cycle {cycle}: undo");
            let redone = fixture.redo().await.expect("redo");
            assert_eq!(redone.restored_files, path_list(&["a.txt"]));
            assert_eq!(fixture.read("a.txt"), "a1\n", "cycle {cycle}: redo");
            assert_eq!(fixture.manager.ephemeral_count(), 0);
        }
        assert_eq!(fixture.snapshot_rows(), 1);
        assert!(matches!(
            fixture.redo().await,
            Err(SnapshotHistoryError::NothingToRedo)
        ));
    }

    #[tokio::test]
    async fn multiple_snapshots_walk_back_and_forward_in_order() {
        let fixture = Fixture::new();
        fixture.seed("a.txt", "a0\n");
        fixture.seed("b.txt", "b0\n");
        let r1 = fixture.edit("a.txt", "a1\n").await;
        let r2 = fixture.edit("b.txt", "b1\n").await;
        let r3 = fixture.edit("a.txt", "a2\n").await;
        assert_eq!(fixture.snapshot_rows(), 3);

        // Undo newest edit (a), then b, then the first a edit.
        let u1 = fixture.undo().await.expect("undo r3");
        assert_eq!(u1.snapshot_id, r3.id);
        assert_eq!(fixture.read("a.txt"), "a1\n");
        assert_eq!(fixture.read("b.txt"), "b1\n");
        assert_eq!((u1.undo_available, u1.redo_available), (2, 1));

        let u2 = fixture.undo().await.expect("undo r2");
        assert_eq!(u2.snapshot_id, r2.id);
        assert_eq!(fixture.read("a.txt"), "a1\n");
        assert_eq!(fixture.read("b.txt"), "b0\n");
        assert_eq!((u2.undo_available, u2.redo_available), (1, 2));

        let u3 = fixture.undo().await.expect("undo r1");
        assert_eq!(u3.snapshot_id, r1.id);
        assert_eq!(fixture.read("a.txt"), "a0\n");
        assert_eq!(fixture.read("b.txt"), "b0\n");
        assert_eq!((u3.undo_available, u3.redo_available), (0, 3));

        // Bottom of the stack: repeat undo is idempotent (pre-T58 behavior),
        // returns the oldest snapshot and does not grow the redo stack.
        let again = fixture.undo().await.expect("idempotent bottom undo");
        assert_eq!(again.snapshot_id, r1.id);
        assert_eq!(again.restored_files, path_list(&["a.txt"]));
        assert_eq!((again.undo_available, again.redo_available), (0, 3));
        assert_eq!(fixture.read("a.txt"), "a0\n");

        // Redo the first edit, then the second, then the third.
        let d1 = fixture.redo().await.expect("redo edit 1");
        assert_eq!((d1.undo_available, d1.redo_available), (1, 2));
        assert_eq!(fixture.read("a.txt"), "a1\n");
        assert_eq!(fixture.read("b.txt"), "b0\n");

        let d2 = fixture.redo().await.expect("redo edit 2");
        assert_eq!((d2.undo_available, d2.redo_available), (2, 1));
        assert_eq!(fixture.read("a.txt"), "a1\n");
        assert_eq!(fixture.read("b.txt"), "b1\n");

        let d3 = fixture.redo().await.expect("redo edit 3");
        assert_eq!((d3.undo_available, d3.redo_available), (3, 0));
        assert_eq!(fixture.read("a.txt"), "a2\n");
        assert_eq!(fixture.read("b.txt"), "b1\n");
        assert!(matches!(
            fixture.redo().await,
            Err(SnapshotHistoryError::NothingToRedo)
        ));

        // Undo after the full redo cycle walks the same branch backwards again.
        assert_eq!(
            fixture.undo().await.expect("undo r3 again").snapshot_id,
            r3.id
        );
        assert_eq!(fixture.read("a.txt"), "a1\n");
        assert_eq!(
            fixture.undo().await.expect("undo r2 again").snapshot_id,
            r2.id
        );
        assert_eq!(fixture.read("b.txt"), "b0\n");
        assert_eq!(
            fixture.undo().await.expect("undo r1 again").snapshot_id,
            r1.id
        );
        assert_eq!(fixture.read("a.txt"), "a0\n");
        assert_eq!(fixture.snapshot_rows(), 3);
        assert!(!fixture.workspace.join(".git").exists());
    }

    #[tokio::test]
    async fn a_new_edit_invalidates_redo_and_starts_a_new_branch() {
        let fixture = Fixture::new();
        fixture.seed("a.txt", "a0\n");
        let _r1 = fixture.edit("a.txt", "a1\n").await;
        let _r2 = fixture.edit("a.txt", "a2\n").await;
        let r1 = fixture
            .repository
            .list_snapshots(fixture.session_id)
            .expect("rows")
            .last()
            .cloned()
            .expect("r1");
        let undone = fixture.undo().await.expect("undo r2");
        assert_eq!(undone.redo_available, 1);
        assert_eq!(fixture.read("a.txt"), "a1\n");

        // New agent edit from the undone state: pre-edit snapshot r3 captures a1.
        let r3 = fixture.edit("a.txt", "a3\n").await;
        let undo_after_edit = fixture.undo().await.expect("undo r3");
        assert_eq!(undo_after_edit.snapshot_id, r3.id);
        assert_eq!(
            undo_after_edit.redo_available, 1,
            "only the new branch is redoable"
        );
        assert_eq!(fixture.read("a.txt"), "a1\n");
        // r1 is still undoable on this branch; r2 (the abandoned branch) is not.
        let back = fixture.undo().await.expect("undo r1 on current branch");
        assert_eq!(back.snapshot_id, r1.id);
        assert_eq!(back.undo_available, 0);
        assert_eq!(fixture.read("a.txt"), "a0\n");
        assert_eq!(fixture.snapshot_rows(), 3);
    }

    #[tokio::test]
    async fn accepting_a_new_turn_invalidates_redo_but_keeps_undo() {
        let fixture = Fixture::new();
        fixture.seed("a.txt", "a0\n");
        fixture.seed("b.txt", "b0\n");
        let _r1 = fixture.edit("a.txt", "a1\n").await;
        let _r2 = fixture.edit("b.txt", "b1\n").await;
        fixture.undo().await.expect("undo r2");
        assert_eq!(fixture.history.redo_len(fixture.session_id), 1);

        // Simulates `send_prompt`/`start_turn` accepting a new turn: redo is
        // dropped even before any snapshot is written.
        fixture
            .history
            .invalidate_redo(&fixture.manager, fixture.session_id);
        assert_eq!(fixture.history.redo_len(fixture.session_id), 0);
        assert_eq!(fixture.manager.ephemeral_count(), 0);
        assert!(matches!(
            fixture.redo().await,
            Err(SnapshotHistoryError::NothingToRedo)
        ));
        // Undo still walks the remaining branch.
        let back = fixture.undo().await.expect("undo r1");
        assert_eq!(fixture.read("a.txt"), "a0\n");
        assert_eq!(fixture.read("b.txt"), "b0\n");
        assert_eq!(back.redo_available, 1);
        assert_eq!(fixture.snapshot_rows(), 2);
    }

    #[tokio::test]
    async fn redo_stack_is_bounded_to_ten_points_per_session() {
        let fixture = Fixture::new();
        fixture.seed("a.txt", "v0\n");
        for step in 1..=12 {
            fixture.edit("a.txt", &format!("v{step}\n")).await;
        }
        for step in (1..=12).rev() {
            let undone = fixture.undo().await.expect("undo");
            assert_eq!(fixture.read("a.txt"), format!("v{}\n", step - 1));
            assert!(undone.redo_available <= MAX_REDO_POINTS);
        }
        assert_eq!(
            fixture.history.redo_len(fixture.session_id),
            MAX_REDO_POINTS
        );
        assert_eq!(fixture.manager.ephemeral_count(), MAX_REDO_POINTS);

        // Only the newest ten undo steps (states after edits 1..10) are redoable.
        for step in 1..=10 {
            fixture.redo().await.expect("redo within bound");
            assert_eq!(fixture.read("a.txt"), format!("v{step}\n"));
        }
        assert_eq!(fixture.manager.ephemeral_count(), 0);
        assert!(matches!(
            fixture.redo().await,
            Err(SnapshotHistoryError::NothingToRedo)
        ));
        assert_eq!(
            fixture.snapshot_rows(),
            12,
            "bounded redo never touches rows"
        );
    }

    #[tokio::test]
    async fn empty_history_errors_are_clean_and_do_not_touch_the_workspace() {
        let fixture = Fixture::new();
        fixture.seed("a.txt", "a0\n");
        assert!(matches!(
            fixture.undo().await,
            Err(SnapshotHistoryError::NothingToUndo)
        ));
        assert_eq!(
            fixture.undo().await.expect_err("still nothing").to_string(),
            "nothing to undo for this session yet — run a turn that edits a file first"
        );
        assert!(matches!(
            fixture.redo().await,
            Err(SnapshotHistoryError::NothingToRedo)
        ));
        assert_eq!(
            fixture
                .redo()
                .await
                .expect_err("nothing to redo")
                .to_string(),
            "Nothing to redo."
        );
        assert_eq!(fixture.snapshot_rows(), 0);
        assert_eq!(fixture.manager.ephemeral_count(), 0);
        assert_eq!(fixture.read("a.txt"), "a0\n");
        // Invalidation / clearing unknown sessions is a harmless no-op.
        fixture
            .history
            .invalidate_redo(&fixture.manager, Uuid::new_v4());
        fixture
            .history
            .clear_session(&fixture.manager, Uuid::new_v4());
        fixture.history.clear_all(&fixture.manager);
        assert_eq!(fixture.history.redo_len(Uuid::new_v4()), 0);
    }

    #[tokio::test]
    async fn deleted_snapshot_rows_rebuild_the_undo_stack_and_clear_redo() {
        let fixture = Fixture::new();
        fixture.seed("a.txt", "a0\n");
        fixture.seed("b.txt", "b0\n");
        let _r1 = fixture.edit("a.txt", "a1\n").await;
        let r2 = fixture.edit("b.txt", "b1\n").await;
        fixture.undo().await.expect("undo r2");
        assert_eq!(fixture.history.redo_len(fixture.session_id), 1);

        // Simulate rewind: the newest snapshot row is removed from SQLite.
        assert!(fixture
            .repository
            .delete_snapshot(r2.id)
            .expect("delete snapshot row"));
        assert!(matches!(
            fixture.redo().await,
            Err(SnapshotHistoryError::NothingToRedo)
        ));
        assert_eq!(fixture.manager.ephemeral_count(), 0);
        let undone = fixture.undo().await.expect("undo r1 after rebuild");
        assert_eq!(fixture.read("a.txt"), "a0\n");
        assert_eq!(undone.undo_available, 0);
        assert_eq!(fixture.snapshot_rows(), 1);
    }

    #[tokio::test]
    async fn redo_refuses_to_write_through_a_symlinked_parent() {
        let fixture = Fixture::new();
        fixture.seed("dir/note.txt", "inside\n");
        let outside = fixture.lab.path().join("outside");
        fs::create_dir_all(&outside).expect("outside dir");
        fs::write(outside.join("note.txt"), "outside\n").expect("outside file");

        fixture.edit("dir/note.txt", "changed\n").await;
        fixture.undo().await.expect("undo");
        assert_eq!(fixture.read("dir/note.txt"), "inside\n");

        // Swap the workspace parent for a symlink that escapes the workspace.
        fs::remove_dir_all(fixture.workspace.join("dir")).expect("remove dir");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, fixture.workspace.join("dir")).expect("symlink");
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&outside, fixture.workspace.join("dir"))
            .expect("symlink");

        let error = fixture
            .redo()
            .await
            .expect_err("redo must refuse symlink escape");
        assert!(
            matches!(error, SnapshotHistoryError::Snapshot(_)),
            "expected snapshot error, got {error:?}"
        );
        let message = error.to_string();
        assert!(
            message.contains("refusing to restore") || message.contains("outside the workspace"),
            "{message}"
        );
        assert_eq!(
            fs::read_to_string(outside.join("note.txt")).expect("outside still readable"),
            "outside\n",
            "redo must never write through a symlink"
        );
        // The failed redo point stays available for a retry, and the persisted
        // snapshot rows are untouched.
        assert_eq!(fixture.history.redo_len(fixture.session_id), 1);
        assert_eq!(fixture.snapshot_rows(), 1);
        // Restore a clean workspace before TempDir cleanup on all platforms.
        #[cfg(windows)]
        fs::remove_dir(fixture.workspace.join("dir")).expect("remove directory link");
        #[cfg(unix)]
        fs::remove_file(fixture.workspace.join("dir")).expect("remove symlink");
        fs::create_dir_all(fixture.workspace.join("dir")).expect("recreate dir");
    }

    #[tokio::test]
    async fn undo_refuses_to_write_through_a_symlinked_parent_and_keeps_stacks() {
        let fixture = Fixture::new();
        fixture.seed("dir/note.txt", "inside\n");
        let outside = fixture.lab.path().join("outside");
        fs::create_dir_all(&outside).expect("outside dir");
        fs::write(outside.join("note.txt"), "outside\n").expect("outside file");

        fixture.edit("dir/note.txt", "changed\n").await;
        fs::remove_dir_all(fixture.workspace.join("dir")).expect("remove dir");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, fixture.workspace.join("dir")).expect("symlink");
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&outside, fixture.workspace.join("dir"))
            .expect("symlink");

        let error = fixture
            .undo()
            .await
            .expect_err("undo must refuse symlink escape");
        assert!(matches!(error, SnapshotHistoryError::Snapshot(_)));
        assert_eq!(
            fs::read_to_string(outside.join("note.txt")).expect("outside still readable"),
            "outside\n"
        );
        // Failed undo leaves the undo stack intact (redo point is discarded).
        assert_eq!(fixture.history.redo_len(fixture.session_id), 0);
        assert_eq!(fixture.manager.ephemeral_count(), 0);
        assert_eq!(fixture.snapshot_rows(), 1);
        #[cfg(windows)]
        fs::remove_dir(fixture.workspace.join("dir")).expect("remove directory link");
        #[cfg(unix)]
        fs::remove_file(fixture.workspace.join("dir")).expect("remove symlink");
        fs::create_dir_all(fixture.workspace.join("dir")).expect("recreate dir");
    }

    #[tokio::test]
    async fn history_is_scoped_per_session() {
        let fixture = Fixture::new();
        let other = fixture
            .repository
            .create_session(&NewSession::new(
                fixture.workspace.to_string_lossy(),
                "test-model",
            ))
            .expect("second session");
        fixture.seed("a.txt", "a0\n");
        fixture.seed("b.txt", "b0\n");
        fixture.edit("a.txt", "a1\n").await;
        fixture.edit("b.txt", "b1\n").await;
        let other_snapshot = fixture
            .manager
            .snapshot(other.id, fixture.message_id, &[PathBuf::from("b.txt")])
            .await
            .expect("other session snapshot");

        fixture.undo().await.expect("undo own session");
        assert_eq!(fixture.history.redo_len(fixture.session_id), 1);
        assert_eq!(fixture.history.redo_len(other.id), 0);
        assert!(matches!(
            fixture
                .history
                .redo(&fixture.repository, &fixture.manager, other.id)
                .await,
            Err(SnapshotHistoryError::NothingToRedo)
        ));
        assert_eq!(fixture.snapshot_rows(), 2);
        assert_eq!(
            fixture
                .repository
                .list_snapshots(other.id)
                .expect("other rows"),
            vec![other_snapshot]
        );
        let other_undo = fixture
            .history
            .undo(&fixture.repository, &fixture.manager, other.id)
            .await
            .expect("other session undo");
        assert_eq!(other_undo.restored_files, path_list(&["b.txt"]));
        // The other session's own snapshot captured b.txt while it was "b1".
        assert_eq!(fixture.read("b.txt"), "b1\n");
        // Session A's undo only touched b.txt, so its a.txt edit stays put.
        assert_eq!(fixture.read("a.txt"), "a1\n");
        assert!(Path::new(&fixture.workspace).is_dir());
    }
}
