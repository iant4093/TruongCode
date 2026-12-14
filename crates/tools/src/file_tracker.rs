//! In-memory file read/hash tracker (owned by T1.B1).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::path_util::{normalize_lexical, normalize_path};

/// Lowercase hexadecimal BLAKE3 digest of `bytes`.
///
/// Every file hash recorded in a [`FileTracker`] and every hash published in
/// tool metadata uses this exact encoding.
pub(crate) fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// Thread-safe in-memory [`FileTracker`].
///
/// Records are keyed by normalized absolute paths: the key is lexically
/// normalized (`.`/`..` collapsed) and rendered with `/` separators on every
/// platform, so `/work/./a.txt`, `/work/a.txt` and (on Windows)
/// `C:\work\a.txt` / `C:/work/a.txt` all address one record. The stored
/// [`FileRecord::path`] is that normalized key.
#[derive(Debug, Default)]
pub struct InMemoryFileTracker {
    records: RwLock<HashMap<String, FileRecord>>,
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

    fn read_records(&self) -> RwLockReadGuard<'_, HashMap<String, FileRecord>> {
        match self.records.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn write_records(&self) -> RwLockWriteGuard<'_, HashMap<String, FileRecord>> {
        match self.records.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl FileTracker for InMemoryFileTracker {
    fn record(&self, path: &Path, hash: &str) {
        let key = Self::key(path);
        self.write_records().insert(
            key.clone(),
            FileRecord {
                path: PathBuf::from(key),
                hash: hash.to_owned(),
            },
        );
    }

    fn get(&self, path: &Path) -> Option<FileRecord> {
        self.read_records().get(&Self::key(path)).cloned()
    }

    fn invalidate(&self, path: &Path) {
        self.write_records().remove(&Self::key(path));
    }

    fn clear(&self) {
        self.write_records().clear();
    }
}
