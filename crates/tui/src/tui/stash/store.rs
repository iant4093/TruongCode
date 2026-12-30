//! One private file per canonical workspace. Bind it to the physical
//! project too, so a replacement directory cannot inherit saved drafts.
use crate::{
    runtime::Runtime,
    tui::{
        app::workspace_host::directory_id,
        editor::ProtectedValues,
        preference_store::{self, StoreLock},
        state::stash::saved::{Action, Entry, BLOCKED},
        workspace::DirectoryId,
    },
    worktrees::WorkspaceDirectory,
};
use opencode_storage::snapshots::workspace_hash;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::PathBuf};
use uuid::Uuid;

pub(super) const INVALID: &str =
    "Cannot verify private saved drafts for this project. Storage was left unchanged.";
pub(super) const STALE: &str =
    "Saved draft changed or disappeared. Reopen the draft browser and press Tab to refresh.";
const FULL: &str = "Saved drafts full (50 entries or 1 MiB). Remove a saved draft first.";
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_ENTRIES: usize = 50;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileData {
    version: u8,
    workspace: String,
    device: u64,
    directory: u64,
    entries: Vec<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reference_check: Option<[u8; 32]>,
}

impl FileData {
    /// Plain stores keep their original format. A store containing
    /// references binds all offsets to the exact saved rows. This catches
    /// partial edits and dropped fields. Save and restore separately verify
    /// live worker policy, storage ownership and the reviewed labels.
    fn check(&self) -> Result<Option<[u8; 32]>> {
        if !self.entries.iter().any(Entry::marked) {
            return Ok(None);
        }
        let bytes = serde_json::to_vec(&self.entries).map_err(|_| INVALID)?;
        Ok(Some(*blake3::hash(&bytes).as_bytes()))
    }

    fn format(&self) -> u8 {
        if self.reference_check.is_some() {
            2
        } else {
            1
        }
    }
}

pub(in crate::tui::app) struct Store {
    directory: PathBuf,
    identity: DirectoryId,
    project: DirectoryId,
    workspace: String,
    filename: String,
}

impl Store {
    pub(in crate::tui::app) fn new(runtime: &Runtime) -> Option<Self> {
        let root = &runtime.workspace_root;
        let directory = preference_store::history_directory(runtime)?;
        let workspace = workspace_hash(root);
        Some(Self {
            identity: directory_id(&directory).ok()?,
            project: directory_id(root).ok()?,
            directory,
            filename: format!("tui-drafts-{workspace}.json"),
            workspace,
        })
    }

    fn pins(&self, runtime: &Runtime) -> Result<(WorkspaceDirectory, WorkspaceDirectory)> {
        let now = Self::new(runtime).ok_or(INVALID)?;
        if now.workspace != self.workspace
            || now.identity != self.identity
            || now.project != self.project
            || now.directory != self.directory
        {
            return Err(INVALID);
        }
        Ok((
            WorkspaceDirectory::open(&self.directory).map_err(|_| INVALID)?,
            WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| INVALID)?,
        ))
    }

    fn read(&self) -> Result<FileData> {
        let Some(bytes) =
            preference_store::read_private(&self.directory.join(&self.filename), MAX_BYTES)
                .map_err(|_| INVALID)?
        else {
            return Ok(FileData {
                version: 1,
                workspace: self.workspace.clone(),
                device: self.project.device,
                directory: self.project.file,
                entries: Vec::new(),
                reference_check: None,
            });
        };
        let data: FileData = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let mut ids = HashSet::new();
        if data.version != data.format()
            || data.workspace != self.workspace
            || data.device != self.project.device
            || data.directory != self.project.file
            || data.entries.len() > MAX_ENTRIES
            || data
                .entries
                .iter()
                .any(|entry| !entry.valid() || !ids.insert(entry.id))
            || data.reference_check != data.check()?
        {
            return Err(INVALID);
        }
        Ok(data)
    }

    pub(super) fn access(
        &self,
        runtime: &Runtime,
        protected: &ProtectedValues,
        action: Action,
        selected: Option<&Entry>,
    ) -> Result<Vec<Entry>> {
        let (store, project) = self.pins(runtime)?;
        let writing = matches!(action, Action::Save | Action::Delete);
        let _lock = if writing {
            let guard =
                StoreLock::acquire(&self.directory.join(format!(".{}.lock", self.filename)))
                    .map_err(|_| "Saved drafts are busy or unavailable. Try again.")?;
            preference_store::check_private(&guard.0).map_err(|_| INVALID)?;
            Some(guard)
        } else {
            None
        };
        // Always work from the latest complete file. Other terminals can
        // insert or remove unrelated rows while a review is visible.
        let mut data = self.read()?;
        let redactor = protected.output_redactor();
        let safe = |row: &Entry| {
            row.valid()
                && !protected.contains_diff_value(&row.text)
                && (!redactor.is_active() || redactor.redact(&row.text) == row.text)
        };
        let current = || {
            store.is_current()
                && project.is_current()
                && directory_id(&self.directory).ok() == Some(self.identity)
                && directory_id(&runtime.workspace_root).ok() == Some(self.project)
        };
        if !data.entries.iter().all(safe) || !current() {
            return Err(INVALID);
        }
        match action {
            Action::Load => {}
            Action::Review | Action::Save => {
                let proposed = selected.ok_or(BLOCKED)?;
                if !safe(proposed) || !runtime.can_forward_verbatim(&proposed.text) {
                    return Err(BLOCKED);
                }
                if data.entries.len() >= MAX_ENTRIES {
                    return Err(FULL);
                }
                if action == Action::Review {
                    return Ok(vec![proposed.clone()]);
                }
                let mut copy = proposed.clone();
                copy.id = Uuid::new_v4();
                copy.created = opencode_core::now_millis();
                data.entries.insert(0, copy);
            }
            Action::Copy
            | Action::Preview
            | Action::Read
            | Action::ReadPage(_)
            | Action::Delete => {
                let selected = selected.ok_or(STALE)?;
                let index = data
                    .entries
                    .iter()
                    .position(|row| row == selected)
                    .ok_or(STALE)?;
                if action != Action::Delete {
                    return Ok(vec![data.entries.remove(index)]);
                }
                data.entries.remove(index);
            }
        }
        if writing {
            data.reference_check = data.check()?;
            data.version = data.format();
            let bytes = serde_json::to_vec(&data).map_err(|_| INVALID)?;
            if bytes.len() as u64 > MAX_BYTES {
                return Err(FULL);
            }
            preference_store::replace_checked(
                &self.directory,
                &self.filename,
                &bytes,
                MAX_BYTES,
                current,
            )
            .map_err(|_| INVALID)?;
        }
        Ok(data.entries)
    }
}
