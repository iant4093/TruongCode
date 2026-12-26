//! One-shot runs keep all chat rows in memory. Hidden Git and full tool
//! output need a real filesystem, scoped to the lifetime of the run.

use super::{
    database_path, ApprovalRecord, ConfigPaths, GitSnapshotManager, PermissionError, Runtime,
    RuntimeError, SnapshotError, SnapshotManager, SnapshotRecord, TOOL_OUTPUT_DIRNAME,
};
use crate::worktrees::{checked_user_directory, WorkspaceDirectory};
use async_trait::async_trait;
use opencode_core::permission::engine::ApprovalCheck;
use opencode_storage::repository::ReadOnlyApprovals;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;
use uuid::Uuid;

#[cfg(test)]
mod tests;

fn unavailable() -> RuntimeError {
    RuntimeError::TemporaryStorage
}

struct Scratch {
    path: PathBuf,
    parent: WorkspaceDirectory,
    directory: WorkspaceDirectory,
}

impl Scratch {
    fn create(temp: &Path, protected: &[&Path]) -> Result<Self, RuntimeError> {
        let root = checked_user_directory(temp).map_err(|_| unavailable())?;
        let parent = WorkspaceDirectory::open(&root).map_err(|_| unavailable())?;
        for path in protected {
            let path = checked_user_directory(path).map_err(|_| unavailable())?;
            if root.starts_with(&path) {
                return Err(unavailable());
            }
            // Also reject a differently spelled alias of an application
            // directory, including through a case-insensitive volume.
            match super::canonicalize_workspace(&path) {
                Ok(path) if root.starts_with(&path) => return Err(unavailable()),
                Ok(_) => (),
                Err(RuntimeError::Workspace(e)) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err(unavailable()),
            }
        }
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt};
            let meta = fs::metadata(&root).map_err(|_| unavailable())?;
            // A shared temporary directory needs sticky-bit protection.
            // SAFETY: geteuid has no arguments or preconditions.
            if (meta.uid() != 0 && meta.uid() != unsafe { libc::geteuid() })
                || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0)
            {
                return Err(unavailable());
            }
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        let path = root.join(format!("tc-{}", Uuid::new_v4().simple()));
        if !parent.is_current() {
            return Err(unavailable());
        }
        // Exactly one new private directory. No user-selected location or
        // pre-existing directory is ever registered for recursive cleanup.
        builder.create(&path).map_err(|_| unavailable())?;
        let directory = WorkspaceDirectory::open(&path).map_err(|_| unavailable())?;
        let scratch = Self {
            path,
            parent,
            directory,
        };
        if !scratch.current() {
            return Err(unavailable());
        }
        Ok(scratch)
    }

    fn current(&self) -> bool {
        self.parent.is_current() && self.directory.is_current()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.current() || fs::remove_dir_all(&self.path).is_err() {
            let _ = writeln!(
                std::io::stderr(),
                "warning: Temporary run files may remain. Their location changed or cleanup failed."
            );
        }
    }
}

#[derive(Default)]
struct History {
    latest: HashMap<Uuid, SnapshotRecord>,
    known: HashSet<Uuid>,
    closed: bool,
}

struct Inner {
    workspace: WorkspaceDirectory,
    approvals: ReadOnlyApprovals,
    snapshots: GitSnapshotManager,
    history: Mutex<History>,
    scratch: Scratch,
}

#[derive(Clone)]
pub(super) struct Session(Arc<Inner>);

impl Session {
    pub(super) fn new(
        paths: &ConfigPaths,
        root: &Path,
        key: &str,
        state: Option<&Path>,
    ) -> Result<(Self, Vec<ApprovalRecord>), RuntimeError> {
        let workspace = WorkspaceDirectory::open(root).map_err(|_| unavailable())?;
        if root != super::canonicalize_workspace(&paths.workspace_root)?
            || key != opencode_core::normalize_path(root)
        {
            return Err(unavailable());
        }
        let (approvals, rules) = ReadOnlyApprovals::open(&database_path(paths), key)?;
        let mut protected = vec![root, &paths.data_dir, &paths.global_config_dir];
        let state = state
            .map(Path::to_owned)
            .or_else(opencode_storage::snapshots::default_state_root);
        if let Some(state) = &state {
            protected.push(state);
        }
        let scratch = Scratch::create(&std::env::temp_dir(), &protected)?;
        if !workspace.is_current() {
            return Err(unavailable());
        }
        // The DB argument is private too. Neither capture nor restore
        // of known in-memory records needs a disk-backed connection.
        let snapshots = GitSnapshotManager::new(
            root.to_owned(),
            scratch.path.clone(),
            scratch.path.join("snapshot.db"),
        )?;
        Ok((
            Self(Arc::new(Inner {
                workspace,
                approvals,
                snapshots,
                history: Mutex::default(),
                scratch,
            })),
            rules,
        ))
    }

    pub(super) fn manager(&self) -> GitSnapshotManager {
        self.0.snapshots.clone()
    }

    pub(super) fn tool_outputs(&self) -> PathBuf {
        self.0.scratch.path.join(TOOL_OUTPUT_DIRNAME)
    }

    pub(super) fn approval_check(&self) -> ApprovalCheck {
        let session = self.clone();
        Arc::new(move |action, pattern| {
            let blocked =
                || PermissionError::Other("Could not verify the saved project approval.".into());
            if !session.current() {
                return Err(blocked());
            }
            let effect = session
                .0
                .approvals
                .effect(action, pattern)
                .map_err(|_| blocked())?;
            session.current().then_some(effect).ok_or_else(blocked)
        })
    }

    fn current(&self) -> bool {
        self.0.workspace.is_current() && self.0.scratch.current()
    }

    pub(super) async fn finish(&self) {
        // An interrupted tool may have dropped its future while Git was
        // still working. Wait for that capture before retiring the directory.
        self.0.history.lock().await.closed = true;
    }
}

fn stopped() -> SnapshotError {
    SnapshotError::Storage("Temporary run storage is no longer available.".into())
}

#[async_trait]
impl SnapshotManager for Session {
    async fn snapshot(
        &self,
        session: Uuid,
        message: Uuid,
        paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        let owner = self.clone();
        let paths = paths.to_owned();
        // Keep the guard and lock alive through the blocking Git operation
        // even if the runner cancels its wait for the result.
        tokio::spawn(async move {
            let mut history = owner.0.history.lock().await;
            if history.closed || !owner.current() {
                return Err(stopped());
            }
            let record = owner
                .0
                .snapshots
                .snapshot_ephemeral(session, message, &paths)
                .await?;
            if !owner.current() {
                return Err(stopped());
            }
            history.known.insert(record.id);
            history.latest.insert(session, record.clone());
            Ok(record)
        })
        .await
        .map_err(|_| stopped())?
    }

    async fn restore(&self, id: Uuid) -> Result<(), SnapshotError> {
        let owner = self.clone();
        tokio::spawn(async move {
            let history = owner.0.history.lock().await;
            if history.closed || !owner.current() {
                return Err(stopped());
            }
            if !history.known.contains(&id) {
                return Err(SnapshotError::NotFound(id));
            }
            owner.0.snapshots.restore(id).await
        })
        .await
        .map_err(|_| stopped())?
    }

    async fn latest(&self, session: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        let history = self.0.history.lock().await;
        if history.closed || !self.current() {
            return Err(stopped());
        }
        Ok(history.latest.get(&session).cloned())
    }
}

impl Runtime {
    pub(super) fn runner_snapshots(&self) -> Arc<dyn SnapshotManager> {
        match &self.temporary {
            Some(owner) => Arc::new(owner.clone()),
            None => Arc::new(self.snapshot_manager.clone()),
        }
    }
}
