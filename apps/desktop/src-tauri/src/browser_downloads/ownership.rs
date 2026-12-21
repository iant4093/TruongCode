//! Correlate native completions without retaining request URLs in history.
use std::collections::{hash_map::RandomState, HashMap};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};

use tauri::Url;

#[derive(Default)]
pub(super) struct Ownership {
    keys: [RandomState; 2],
    pending: HashMap<Source, Pending>,
    pub(super) directories: HashMap<String, String>,
    pub(super) files: HashMap<String, String>,
}

impl std::fmt::Debug for Ownership {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ownership")
            .field("pending", &self.pending.len())
            .finish_non_exhaustive()
    }
}

#[derive(PartialEq, Eq, Hash)]
struct Source {
    tab: Option<String>,
    url: [u64; 2],
}

#[derive(Default)]
struct Pending {
    requests: Vec<(String, PathBuf)>,
    successes: usize,
    failures: usize,
    declined: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Completed,
    Failed,
    Ambiguous,
}

impl From<bool> for Outcome {
    fn from(success: bool) -> Self {
        if success {
            Self::Completed
        } else {
            Self::Failed
        }
    }
}

impl Ownership {
    fn source(&self, tab: Option<&str>, url: &Url) -> Source {
        // The display string can collapse every data: URL or two different
        // token values. Fingerprint the complete serialization under two
        // independent per-store keys. Nothing here goes to the UI or disk.
        Source {
            tab: tab.map(str::to_owned),
            url: self.keys.each_ref().map(|key| key.hash_one(url.as_str())),
        }
    }

    pub(super) fn reserve(
        &mut self,
        tab: Option<&str>,
        url: &Url,
        id: &str,
        path: &Path,
        directory: String,
    ) {
        let source = self.source(tab, url);
        self.pending
            .entry(source)
            .or_default()
            .requests
            .push((id.into(), path.into()));
        self.directories.insert(id.into(), directory);
    }

    pub(super) fn declined(&mut self, tab: Option<&str>, url: &Url) {
        // WebView2 may notify failure for a request the host cancelled.
        // Never consume an accepted download's slot for that notification.
        let source = self.source(tab, url);
        if let Some(batch) = self.pending.get_mut(&source) {
            batch.declined = batch.declined.saturating_add(1);
        }
    }

    pub(super) fn forget(&mut self, id: &str) {
        self.directories.remove(id);
        self.files.remove(id);
    }

    pub(super) fn resolve(
        &mut self,
        tab: Option<&str>,
        url: &Url,
        reported: Option<&Path>,
        success: bool,
    ) -> Vec<(String, Outcome)> {
        let source = self.source(tab, url);
        let Some(batch) = self.pending.get_mut(&source) else {
            return Vec::new();
        };
        let mut resolved = Vec::new();
        if tab.is_none() {
            // Direct, unscoped callers have an ordered API. This cannot
            // resolve a request bound to any native tab.
            let (id, _) = batch.requests.remove(0);
            resolved.push((id, success.into()));
        } else if let Some(path) = reported {
            let Some(index) = batch
                .requests
                .iter()
                .position(|(_, reserved)| same_destination(reserved, path))
            else {
                return resolved;
            };
            let (id, _) = batch.requests.remove(index);
            resolved.push((id, success.into()));
        } else if success {
            batch.successes += 1;
        } else if batch.declined > 0 {
            batch.declined -= 1;
            return resolved;
        } else {
            batch.failures += 1;
        }

        // WebKit supplies no destination; WebView2 also omits it on
        // failure. A later exact path can resolve an earlier anonymous
        // outcome by elimination. Mixed pathless results stay unverified.
        if batch.successes + batch.failures == batch.requests.len() {
            let outcome = if batch.successes > 0 && batch.failures > 0 {
                Outcome::Ambiguous
            } else {
                (batch.failures == 0).into()
            };
            resolved.extend(batch.requests.drain(..).map(|(id, _)| (id, outcome)));
            self.pending.remove(&source);
        }
        resolved
    }
}

fn same_destination(reserved: &Path, reported: &Path) -> bool {
    if reserved == reported {
        return true;
    }
    #[cfg(windows)]
    {
        if let (Some(expected), Some(actual)) = (reserved.to_str(), reported.to_str()) {
            return simplified_windows_drive(expected, actual);
        }
    }
    false
}

// Wry simplifies canonical drive paths before passing them to WebView2.
// Accept the corresponding exact drive path only.
#[cfg(any(windows, test))]
pub(super) fn simplified_windows_drive(expected: &str, actual: &str) -> bool {
    expected
        .strip_prefix(r"\\?\")
        .is_some_and(|simple| simple.as_bytes().get(1) == Some(&b':') && simple == actual)
}
