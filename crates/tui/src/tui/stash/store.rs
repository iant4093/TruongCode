//! One private file per canonical workspace. Bind it to the physical
//! project too, so a replacement directory cannot inherit saved drafts.
use crate::{
    runtime::{canonicalize_workspace, Runtime},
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
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{ErrorKind, Read},
    path::PathBuf,
};
use uuid::Uuid;

pub(super) const INVALID: &str =
    "Cannot verify private saved drafts for this project. Storage was left unchanged.";
pub(super) const STALE: &str = "Saved draft changed or disappeared. Open F10 and Tab to refresh.";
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
}

pub(in crate::tui::app) struct Store {
    directory: PathBuf,
    identity: DirectoryId,
    project: DirectoryId,
    workspace: String,
    filename: String,
}

fn private(file: &File) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().map_err(|_| INVALID)?;
        // SAFETY: geteuid takes no arguments and reads the process identity.
        if meta.nlink() != 1 || meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(INVALID);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the live file owns its handle and info is writable.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(INVALID);
        }
        // SAFETY: the preceding call succeeded and initialized every field.
        if unsafe { info.assume_init() }.nNumberOfLinks != 1 {
            return Err(INVALID);
        }
    }
    Ok(())
}

impl Store {
    pub(in crate::tui::app) fn new(runtime: &Runtime) -> Option<Self> {
        let root = &runtime.workspace_root;
        let configured = &runtime.loaded.paths.data_dir;
        if !configured.is_absolute() || !fs::symlink_metadata(configured).ok()?.is_dir() {
            return None;
        }
        let directory = canonicalize_workspace(configured).ok()?;
        if directory.starts_with(root) || configured.starts_with(root) {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = directory.metadata().ok()?;
            // SAFETY: geteuid takes no arguments and reads the process identity.
            if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o022 != 0 {
                return None;
            }
        }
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
        let file = match preference_store::open(&self.directory.join(&self.filename), false) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(FileData {
                    version: 1,
                    workspace: self.workspace.clone(),
                    device: self.project.device,
                    directory: self.project.file,
                    entries: Vec::new(),
                })
            }
            other => other.map_err(|_| INVALID)?,
        };
        private(&file)?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| INVALID)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(INVALID);
        }
        let data: FileData = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        let mut ids = HashSet::new();
        if data.version != 1
            || data.workspace != self.workspace
            || data.device != self.project.device
            || data.directory != self.project.file
            || data.entries.len() > MAX_ENTRIES
            || data
                .entries
                .iter()
                .any(|entry| !entry.valid() || !ids.insert(entry.id))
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
            private(&guard.0)?;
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
            Action::Copy | Action::Delete => {
                let selected = selected.ok_or(STALE)?;
                let index = data
                    .entries
                    .iter()
                    .position(|row| row == selected)
                    .ok_or(STALE)?;
                if action == Action::Copy {
                    return Ok(vec![data.entries.remove(index)]);
                }
                data.entries.remove(index);
            }
        }
        if writing {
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
