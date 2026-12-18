//! Small ready-made implementations of the core traits the runner wires together.
//!
//! These are deliberately tiny, side-effect-free companions to the full
//! implementations in `opencode-tools`, `opencode-storage` and `opencode-core`'s
//! permission engine. They exist so embedders and tests can assemble an
//! [`super::AgentRunnerConfig`] without writing ad-hoc stubs, and so
//! [`super::AgentRunnerConfig::new`] can use safe, inert defaults.
//!
//! * [`NoopFileTracker`] — never records freshness information.
//! * [`NoopSnapshotManager`] — reports successful snapshots without touching
//!   the workspace; undo restores nothing.
//! * [`DenyAllPermissionRequester`] — safe default that denies every request
//!   (nothing is ever auto-approved by accident).
//! * [`AllowAllPermissionRequester`] — explicitly permissive helper for tests
//!   and fully trusted contexts.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use uuid::Uuid;

use crate::file_tracker::{FileRecord, FileTracker};
use crate::now_millis;
use crate::path_util::normalize_path;
use crate::permission::{
    PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use crate::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};

/// [`FileTracker`] that records nothing and always reports a cold cache.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}

    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }

    fn invalidate(&self, _path: &Path) {}

    fn clear(&self) {}
}

/// [`SnapshotManager`] that succeeds without capturing or restoring anything.
///
/// [`SnapshotManager::snapshot`] returns a synthetic [`SnapshotRecord`] (fresh
/// id, empty tree OID, `/`-normalized requested paths), so tools that snapshot
/// before editing keep working when undo is not configured.
/// [`SnapshotManager::restore`] is a no-op and [`SnapshotManager::latest`]
/// always returns `None`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSnapshotManager;

#[async_trait]
impl SnapshotManager for NoopSnapshotManager {
    async fn snapshot(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Ok(SnapshotRecord {
            id: Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid: String::new(),
            files: paths.iter().map(|path| normalize_path(path)).collect(),
            created_at: now_millis(),
        })
    }

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Ok(())
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

/// [`PermissionRequester`] that denies every request immediately.
///
/// This is the safe default of [`super::AgentRunnerConfig::new`]: neither the
/// runner nor a tool can obtain permission unless an explicit requester (for
/// example the permission engine) is configured. No prompt events are
/// published.
#[derive(Debug, Default, Clone, Copy)]
pub struct DenyAllPermissionRequester;

#[async_trait]
impl PermissionRequester for DenyAllPermissionRequester {
    fn is_explicitly_denied(
        &self,
        _action: crate::permission::PermissionAction,
        _target: &str,
    ) -> bool {
        true
    }

    async fn request(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        Ok(PermissionDecision::Deny)
    }
}

/// [`PermissionRequester`] that allows every request immediately.
///
/// Useful for tests that exercise tool dispatch without a permission engine.
/// It never publishes prompt events and never denies; do not wire it into an
/// interactive product path where `Ask` rules are supposed to prompt.
#[derive(Debug, Default, Clone, Copy)]
pub struct AllowAllPermissionRequester;

#[async_trait]
impl PermissionRequester for AllowAllPermissionRequester {
    async fn request(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        Ok(PermissionDecision::Allow)
    }
}
