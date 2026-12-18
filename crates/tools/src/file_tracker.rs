//! In-memory file read/hash tracker (owned by T1.B1).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use uuid::Uuid;

use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::path_util::{normalize_lexical, normalize_path};

/// Lowercase hexadecimal BLAKE3 digest of `bytes`.
///
/// Every file hash recorded in a [`FileTracker`] and every hash published in
/// tool metadata uses this exact encoding.
pub(crate) fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

type Records = HashMap<Option<Uuid>, HashMap<String, FileRecord>>;

/// Thread-safe in-memory [`FileTracker`].
///
/// Records are keyed by normalized absolute paths: the key is lexically
/// normalized (`.`/`..` collapsed) and rendered with `/` separators on every
/// platform, so `/work/./a.txt`, `/work/a.txt` and (on Windows)
/// `C:\work\a.txt` / `C:/work/a.txt` all address one record. The stored
/// [`FileRecord::path`] is that normalized key.
#[derive(Debug, Default)]
pub struct InMemoryFileTracker {
    records: Arc<RwLock<Records>>,
    session: Option<Uuid>,
}

impl InMemoryFileTracker {
    /// Create an empty tracker.
    pub fn new() -> Self {
        Self::default()
    }

    fn key(path: &Path) -> String {
        let normalized = normalize_lexical(path);
        normalize_path(&normalized)
    }

    /// Rebuilding a runner for the same chat keeps its reads. Clearing the
    /// root tracker on undo invalidates all views, including live runners.
    pub fn for_session(&self, session: Uuid) -> Self {
        Self {
            records: Arc::clone(&self.records),
            session: Some(session),
        }
    }
}

impl FileTracker for InMemoryFileTracker {
    fn record(&self, path: &Path, hash: &str) {
        let key = Self::key(path);
        let mut records = self.records.write().unwrap_or_else(|p| p.into_inner());
        records.entry(self.session).or_default().insert(
            key.clone(),
            FileRecord {
                path: PathBuf::from(key),
                hash: hash.to_owned(),
            },
        );
    }

    fn get(&self, path: &Path) -> Option<FileRecord> {
        let records = self.records.read().unwrap_or_else(|p| p.into_inner());
        records.get(&self.session)?.get(&Self::key(path)).cloned()
    }

    fn invalidate(&self, path: &Path) {
        let mut records = self.records.write().unwrap_or_else(|p| p.into_inner());
        let key = Self::key(path);
        if let Some(session) = self.session {
            if let Some(view) = records.get_mut(&Some(session)) {
                view.remove(&key);
            }
        } else {
            for view in records.values_mut() {
                view.remove(&key);
            }
        }
    }

    fn clear(&self) {
        let mut records = self.records.write().unwrap_or_else(|p| p.into_inner());
        if self.session.is_some() {
            records.remove(&self.session);
        } else {
            records.clear();
        }
    }
}
