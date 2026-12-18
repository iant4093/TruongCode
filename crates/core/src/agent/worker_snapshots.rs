//! The parent owns the workspace turn. Index worker edits under the
//! assistant that delegated them so review, undo and rewind agree.
use crate::{SnapshotError, SnapshotManager, SnapshotRecord};
use async_trait::async_trait;
use std::{path::PathBuf, sync::Arc};
use uuid::Uuid;

tokio::task_local! {
    static WORKER_SESSION: Uuid;
}

/// Origin of the edit being captured by a parent-owned snapshot. Storage
/// reads this before crossing into blocking Git work.
pub fn snapshot_worker() -> Option<Uuid> {
    WORKER_SESSION.try_with(|id| *id).ok()
}

/// Attribute snapshots taken in a worker to the delegating assistant turn.
pub struct WorkerSnapshots {
    pub(super) store: Arc<dyn SnapshotManager>,
    pub(super) session: Uuid,
    pub(super) caller: Uuid,
}

impl WorkerSnapshots {
    /// Wrap the real store with the parent's session and delegation message IDs.
    pub fn new(store: Arc<dyn SnapshotManager>, session: Uuid, caller: Uuid) -> Self {
        Self {
            store,
            session,
            caller,
        }
    }
}

#[async_trait]
impl SnapshotManager for WorkerSnapshots {
    async fn snapshot(
        &self,
        worker: Uuid,
        _message: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        WORKER_SESSION
            .scope(
                worker,
                self.store.snapshot(self.session, self.caller, paths),
            )
            .await
    }

    async fn restore(&self, snapshot_id: Uuid) -> Result<(), SnapshotError> {
        self.store.restore(snapshot_id).await
    }

    async fn latest(&self, session: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        self.store.latest(session).await
    }
}
