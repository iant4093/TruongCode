//! File freshness tracking contract used by read/write/edit tools.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A recorded file read. `hash` is the lowercase hex BLAKE3 digest of the
/// file's raw bytes at the time it was last read or written by a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: PathBuf,
    pub hash: String,
}

/// Tracks the last-seen hash of files for a session.
///
/// Keys are normalized absolute paths (resolve against
/// [`crate::ToolContext::working_dir`] before calling). Implementations use
/// interior mutability so the tracker is `Send + Sync`; the concrete
/// in-memory implementation lives in `opencode-tools` (T1.B1).
pub trait FileTracker: Send + Sync {
    /// Record that `path` currently has content hash `hash`.
    fn record(&self, path: &Path, hash: &str);

    /// Last recorded hash for `path`, if it was read/written in this session.
    fn get(&self, path: &Path) -> Option<FileRecord>;

    /// Forget a single path (e.g. after deletion).
    fn invalidate(&self, path: &Path);

    /// Forget every recorded path.
    fn clear(&self);
}
