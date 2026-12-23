//! Local and remote document lifetimes are bounded together. Store only
//! the fingerprint needed for unchanged-file detection between requests.
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

const LIMIT: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SyncAction {
    Cached,
    Open {
        version: i32,
        evicted: Option<PathBuf>,
    },
    Change {
        version: i32,
    },
}

struct Document {
    key: PathBuf,
    version: i32,
    digest: [u8; 32],
}

#[derive(Default)]
pub(super) struct Documents {
    // The least recently requested file is at the front. The small fixed
    // bound lets us keep one owner per path without an auxiliary index.
    open: VecDeque<Document>,
    highest: i32,
}

impl Documents {
    pub(super) fn version(&self, key: &Path) -> Option<i32> {
        self.open
            .iter()
            .find(|item| item.key == key)
            .map(|item| item.version)
    }

    pub(super) fn record(&mut self, key: &Path, content: &str) -> Option<SyncAction> {
        let digest = Sha256::digest(content.as_bytes()).into();
        if let Some(index) = self.open.iter().position(|item| item.key == key) {
            let mut item = self.open.remove(index)?;
            let action = if item.digest == digest {
                SyncAction::Cached
            } else {
                item.version = item.version.checked_add(1)?;
                self.highest = self.highest.max(item.version);
                item.digest = digest;
                SyncAction::Change {
                    version: item.version,
                }
            };
            self.open.push_back(item);
            return Some(action);
        }
        // Before the first eviction every path is new and starts at 1.
        // Once full, a path may have been seen before. Start above every
        // earlier version so a late publication cannot match a reopened file.
        let (version, evicted) = if self.open.len() == LIMIT {
            (
                self.highest.checked_add(1)?,
                Some(self.open.pop_front()?.key),
            )
        } else {
            (1, None)
        };
        self.highest = self.highest.max(version);
        self.open.push_back(Document {
            key: key.to_owned(),
            version,
            digest,
        });
        Some(SyncAction::Open { version, evicted })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identical_requests_refresh_recency_and_reopens_never_alias_a_past_version() {
        let mut docs = Documents::default();
        let files = (0..=LIMIT)
            .map(|n| PathBuf::from(format!("{n}.rs")))
            .collect::<Vec<_>>();
        for key in &files[..LIMIT] {
            assert_eq!(
                docs.record(key, "a"),
                Some(SyncAction::Open {
                    version: 1,
                    evicted: None
                })
            );
        }
        for version in 2..=8 {
            assert_eq!(
                docs.record(&files[1], &format!("b{version}")),
                Some(SyncAction::Change { version })
            );
        }
        for (index, key) in files[..LIMIT].iter().enumerate() {
            if index != 1 {
                assert_eq!(docs.record(key, "a"), Some(SyncAction::Cached));
            }
        }
        assert_eq!(
            docs.record(&files[LIMIT], "c"),
            Some(SyncAction::Open {
                version: 9,
                evicted: Some(files[1].clone())
            })
        );
        assert_eq!(
            docs.record(&files[1], "b8"),
            Some(SyncAction::Open {
                version: 10,
                evicted: Some(files[0].clone())
            })
        );
        assert_eq!(docs.open.len(), LIMIT);
        docs.highest = i32::MAX;
        assert_eq!(docs.record(&files[0], "d"), None);
    }
}
