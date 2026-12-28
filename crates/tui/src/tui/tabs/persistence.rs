//! An opt-in belongs to one physical project and one private user store.
//! There are no paths, titles, prompts, drafts or answers in this file.
//! A disabled, empty generation prevents a stale terminal from undoing an opt-out.
use std::{collections::HashSet, path::PathBuf};

use opencode_storage::snapshots::workspace_hash;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    runtime::Runtime,
    tui::preference_store::{self, StoreLock},
    worktrees::{checked_user_directory, WorkspaceDirectory},
};

const MAX_BYTES: u64 = 16 * 1024;
pub(in crate::tui) const LIMIT: usize = 64;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub(in crate::tui) struct Entry {
    pub id: Uuid,
    pub created: i64,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u8,
    workspace: String,
    project: (u64, u64),
    storage: (u64, u64),
    revision: Uuid,
    enabled: bool,
    tabs: Vec<Entry>,
}

pub(in crate::tui) struct Store {
    project: WorkspaceDirectory,
    storage: WorkspaceDirectory,
    directory: PathBuf,
    name: String,
    saved: Option<Snapshot>,
}

impl Store {
    fn trusted(runtime: &Runtime) -> Option<PathBuf> {
        let data = crate::runtime::history_data(&runtime.loaded.paths);
        let path = checked_user_directory(&data).ok()?;
        (preference_store::history_directory(runtime)? == path).then_some(path)
    }

    pub(in crate::tui) fn open(runtime: &Runtime) -> Option<Self> {
        let directory = Self::trusted(runtime)?;
        let root = &runtime.workspace_root;
        let mut bound = Self {
            project: WorkspaceDirectory::open(root).ok()?,
            storage: WorkspaceDirectory::open(&directory).ok()?,
            directory,
            name: format!("tui-tabs-{}.json", workspace_hash(root)),
            saved: None,
        };
        bound.saved = bound.read(runtime)?;
        bound.is_current(runtime).then_some(bound)
    }

    fn read(&self, runtime: &Runtime) -> Option<Option<Snapshot>> {
        let Some(bytes) =
            preference_store::read_private(&self.directory.join(&self.name), MAX_BYTES).ok()?
        else {
            return Some(None);
        };
        let file: Snapshot = serde_json::from_slice(&bytes).ok()?;
        let mut seen = HashSet::new();
        (file.version == 1
            && file.workspace == workspace_hash(&runtime.workspace_root)
            && file.project == self.project.identity()
            && file.storage == self.storage.identity()
            && !file.revision.is_nil()
            && file.tabs.len() <= LIMIT
            && (file.enabled || file.tabs.is_empty())
            && file
                .tabs
                .iter()
                .all(|e| !e.id.is_nil() && e.created >= 0 && seen.insert(e.id)))
        .then_some(Some(file))
    }

    pub(in crate::tui) fn enabled(&self) -> bool {
        self.saved.as_ref().is_some_and(|file| file.enabled)
    }

    pub(in crate::tui) fn entries(&self) -> &[Entry] {
        self.saved.as_ref().map_or(&[], |file| &file.tabs)
    }

    pub(in crate::tui) fn is_current(&self, runtime: &Runtime) -> bool {
        self.project.is_current()
            && self.storage.is_current()
            && self.name == format!("tui-tabs-{}.json", workspace_hash(&runtime.workspace_root))
            && Self::trusted(runtime).as_ref() == Some(&self.directory)
            && self.read(runtime).as_ref() == Some(&self.saved)
    }

    pub(in crate::tui) fn save(
        &mut self,
        runtime: &Runtime,
        enabled: bool,
        tabs: Vec<Entry>,
        current: impl Fn() -> bool,
    ) -> Option<()> {
        if !self.is_current(runtime)
            || !current()
            || tabs.len() > LIMIT
            || (!enabled && !tabs.is_empty())
        {
            return None;
        }
        if self.enabled() == enabled && self.entries() == tabs {
            return Some(());
        }
        let lock = StoreLock::acquire(&self.directory.join(format!(".{}.lock", self.name))).ok()?;
        preference_store::check_private(&lock.0).ok()?;
        let next = Snapshot {
            version: 1,
            workspace: workspace_hash(&runtime.workspace_root),
            project: self.project.identity(),
            storage: self.storage.identity(),
            revision: Uuid::new_v4(),
            enabled,
            tabs,
        };
        // Check under the lock, including after syncing the temporary file.
        preference_store::replace_checked(
            &self.directory,
            &self.name,
            &serde_json::to_vec(&next).ok()?,
            MAX_BYTES,
            || self.is_current(runtime) && current(),
        )
        .ok()?;
        self.saved = Some(next);
        Some(())
    }
}
