//! Reversible turn undo. The host retains the opaque native redo until
//! the next send or a change of owner. No transcript or file payload is
//! serialized to a webview, shadow database or user-visible backup.
use super::{
    content, io_error, nearest, parent, run_blocking, stale, stamp, storage, storage_path, Batch,
    Directory, GitSnapshotManager, Identity, Inner, RestoreTarget, RewindAction, RewindOutcome,
    RewindPreview, SnapshotError, SqliteRepository, Stamp, Swap,
};
use crate::{history::redo::Recovery, repository::SessionRecord};
use rusqlite::{Connection, TransactionBehavior};
use std::{
    fs,
    io::{self, Read, Write},
    sync::{Arc, Mutex, Weak},
};
use zeroize::Zeroizing;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILES: usize = 512;

struct Original {
    permissions: fs::Permissions,
    bytes: Zeroizing<Vec<u8>>,
}

struct Point {
    name: String,
    parent: (usize, Identity),
    installed: Option<Stamp>,
    digest: Option<blake3::Hash>,
    original: Option<Original>,
}

/// Session-bound and single-use. Retain in the native host only. Dropping
/// this value discards the redo without touching any working file.
pub struct TurnRedo {
    storage: Weak<Mutex<Connection>>,
    manager: Weak<Inner>,
    history: Recovery,
    points: Vec<Point>,
    messages: usize,
}

impl TurnRedo {
    /// Exact primary owner after the undo.
    pub fn session(&self) -> &SessionRecord {
        &self.history.after
    }

    /// Number of transcript rows that would return.
    pub fn restored_messages(&self) -> usize {
        self.messages
    }

    /// Check every path against the current workspace policy before
    /// displaying it and again before calling [GitSnapshotManager::redo_turn].
    pub fn files(&self) -> impl ExactSizeIterator<Item = (&str, RewindAction)> {
        self.points.iter().map(|point| {
            let action = match (point.installed.is_some(), point.original.is_some()) {
                (true, true) => RewindAction::Restore,
                (false, true) => RewindAction::Recreate,
                (true, false) => RewindAction::Remove,
                (false, false) => RewindAction::AlreadyAbsent,
            };
            (point.name.as_str(), action)
        })
    }
}

impl GitSnapshotManager {
    /// Undo a reviewed turn and retain an exact, bounded native redo point.
    /// As for [Self::confirm_rewind], the last policy callback runs under
    /// both locks and must not call storage or wait on the host.
    pub async fn undo_turn(
        &self,
        repo: &SqliteRepository,
        preview: Arc<RewindPreview>,
        still_allowed: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<(RewindOutcome, TurnRedo), SnapshotError> {
        let repo = repo.clone();
        let inner = self.inner.clone();
        run_blocking(move || {
            let _guard = inner.acquire_lock()?;
            inner.verify_root().map_err(io_error)?;
            if preview.files.len() > MAX_FILES {
                return Err(storage("too many paths for a reversible undo"));
            }
            let files = inner.prepare_rewind(&repo, &preview.review, Some(&preview.files))?;
            let digests = proposed_digests(files.as_ref())?;
            let mut db = repo.lock().map_err(storage)?;
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let (mut outcome, history) = Recovery::stage(&tx, &preview.review).map_err(storage)?;
            let points = inner.commit_files(tx, files, still_allowed, |installed| {
                let Some(batch) = installed else {
                    return Ok(Vec::new());
                };
                let stash = batch.stash.as_ref().ok_or_else(|| io_error(stale()))?;
                let mut remaining = MAX_BYTES;
                let points = batch
                    .swaps
                    .iter()
                    .zip(digests)
                    .map(|(swap, digest)| {
                        Point::capture(stash, swap, digest, &mut remaining).map_err(io_error)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                inner.verify_root().map_err(io_error)?;
                Ok(points)
            })?;
            outcome.restored_files = points.iter().map(|p| p.name.clone()).collect();
            let receipt = TurnRedo {
                storage: repo.connection_identity(),
                manager: Arc::downgrade(&inner),
                history,
                points,
                messages: outcome.removed_messages,
            };
            Ok((outcome, receipt))
        })
        .await
    }

    /// Restore this exact undone span if it and the working files remain
    /// unchanged. Never starts a provider or reruns any historical tool.
    /// The synchronous policy callback has the same rules as [Self::undo_turn].
    pub async fn redo_turn(
        &self,
        repo: &SqliteRepository,
        receipt: Arc<TurnRedo>,
        still_allowed: impl FnOnce() -> bool + Send + 'static,
    ) -> Result<SessionRecord, SnapshotError> {
        let repo = repo.clone();
        let inner = self.inner.clone();
        if !receipt.manager.ptr_eq(&Arc::downgrade(&inner))
            || !receipt.storage.ptr_eq(&repo.connection_identity())
        {
            return Err(io_error(stale()));
        }
        run_blocking(move || {
            let _guard = inner.acquire_lock()?;
            inner.verify_root().map_err(io_error)?;
            {
                let db = repo.lock().map_err(storage)?;
                receipt.history.check(&db).map_err(storage)?;
            }
            let files = if receipt.points.is_empty() {
                None
            } else {
                let git = fs::canonicalize(&inner.git_dir).map_err(io_error)?;
                let db = fs::canonicalize(&inner.db_path).map_err(io_error)?;
                let mut batch = Batch::new(&inner.canonical_workspace_root).map_err(io_error)?;
                for point in &receipt.points {
                    let path = batch.root.join(&point.name);
                    if storage_path(&path, &git, &db)
                        || nearest(&path).map_err(io_error)? != point.parent
                    {
                        return Err(io_error(stale()));
                    }
                    batch.prepare(
                        &inner,
                        RestoreTarget {
                            name: point.name.clone(),
                            path,
                            entry: None,
                        },
                    )?;
                    let swap = batch.swaps.last_mut().ok_or_else(|| io_error(stale()))?;
                    let stash = batch.stash.as_ref().ok_or_else(|| io_error(stale()))?;
                    point.propose(stash, swap).map_err(io_error)?;
                }
                Some(batch)
            };
            let mut db = repo.lock().map_err(storage)?;
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let restored = receipt.history.restore(&tx).map_err(storage)?;
            inner.commit_files(tx, files, still_allowed, |_| Ok(restored))
        })
        .await
    }
}

// Hash the actual proposed blobs privately before installing them. A file
// written by somebody else after installation cannot become the expected
// content for a redo, even if that writer restores the modification time.
fn proposed_digests(files: Option<&Batch>) -> Result<Vec<Option<blake3::Hash>>, SnapshotError> {
    let Some(batch) = files else {
        return Ok(Vec::new());
    };
    let stash = batch.stash.as_ref().ok_or_else(|| io_error(stale()))?;
    let mut remaining = MAX_BYTES;
    batch
        .swaps
        .iter()
        .map(|swap| {
            let Some(after) = &swap.after else {
                return Ok(None);
            };
            remaining = remaining
                .checked_sub(after.len)
                .ok_or_else(|| storage("the restored files exceed the reversible undo limit"))?;
            content(stash, &swap.proposed, after.len)
                .map(Some)
                .map_err(io_error)
        })
        .collect()
}

impl Point {
    fn capture(
        stash: &Directory,
        swap: &Swap,
        digest: Option<blake3::Hash>,
        remaining: &mut u64,
    ) -> io::Result<Self> {
        let original = if let Some(before) = &swap.before {
            *remaining = remaining.checked_sub(before.len).ok_or_else(stale)?;
            if !swap.removed || stamp(stash, &swap.saved)? != *before {
                return Err(stale());
            }
            let mut bytes = Zeroizing::new(vec![0u8; before.len as usize]);
            stash.file(&swap.saved, false)?.read_exact(&mut bytes)?;
            if Some(blake3::hash(&bytes)) != swap.reviewed_content
                || stamp(stash, &swap.saved)? != *before
            {
                return Err(stale());
            }
            Some(Original {
                permissions: before.permissions.clone(),
                bytes,
            })
        } else {
            None
        };
        if let Some(after) = &swap.after {
            let (dir, leaf) = parent(&swap.path)?;
            if !swap.installed
                || stamp(&dir, leaf)? != *after
                || Some(content(&dir, leaf, after.len)?) != digest
            {
                return Err(stale());
            }
        }
        Ok(Self {
            name: swap.name.clone(),
            parent: nearest(&swap.path)?,
            installed: swap.after.clone(),
            digest,
            original,
        })
    }

    fn propose(&self, stash: &Directory, swap: &mut Swap) -> io::Result<()> {
        if swap.before != self.installed {
            return Err(stale());
        }
        swap.reviewed_parent = Some(self.parent);
        swap.reviewed_content = self.digest;
        if let Some(original) = &self.original {
            let mut file = stash.file(&swap.proposed, true)?;
            file.write_all(&original.bytes)?;
            super::super::restore_live_permissions(&file, original.permissions.clone())?;
            file.sync_all()?;
            drop(file);
            swap.after = Some(stamp(stash, &swap.proposed)?);
        }
        Ok(())
    }
}
