//! Pre-edit snapshot and undo contract.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One persisted snapshot row (matches the `snapshots` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: Uuid,
    pub session_id: Uuid,
    /// Assistant message that triggered the edit.
    pub message_id: Uuid,
    /// Git tree OID of the workspace before the edit.
    pub git_tree_oid: String,
    /// Normalized (`/`) paths touched by the edit.
    pub files: Vec<String>,
    /// Unix epoch milliseconds.
    pub created_at: i64,
}

/// Typed snapshot failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError {
    #[error("git snapshot error: {0}")]
    Git(String),
    #[error("snapshot storage error: {0}")]
    Storage(String),
    #[error("snapshot not found: {0}")]
    NotFound(Uuid),
    #[error("snapshot i/o error: {0}")]
    Io(String),
    #[error("{0}")]
    Other(String),
}

/// Hidden-directory Git snapshot manager contract.
///
/// The implementation (T1.C2, `GitSnapshotManager` in `opencode-storage`) must
/// never touch the user's `.git`; it uses
/// `GIT_DIR=${XDG_STATE_HOME:-~/.local/state}/opencode-rs/snapshots/<workspace-hash>`
/// and `GIT_WORK_TREE=<workspace-root>`.
#[async_trait]
pub trait SnapshotManager: Send + Sync {
    /// Capture the workspace tree before a mutation. `paths` are the files
    /// about to be touched (used for `SnapshotRecord.files` / undo scope).
    async fn snapshot(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError>;

    /// Restore the files captured by the snapshot (undo).
    async fn restore(&self, snapshot_id: Uuid) -> Result<(), SnapshotError>;

    /// Most recent snapshot for a session, used by `/undo` and `undo`.
    async fn latest(&self, session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError>;
}
