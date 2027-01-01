//! Only metadata about successful manual visits. A saved path can guide
//! the regular /cd walker, never grant access or change a session's cwd.
use super::{directory_id, DirectoryId, Uuid};
use crate::{
    runtime::Runtime,
    tui::{
        excerpt::valid_relative,
        file_search::MAX_QUERY,
        preference_store::{self, StoreLock},
    },
    worktrees::WorkspaceDirectory,
};
use opencode_storage::snapshots::workspace_hash;
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const LIMIT: usize = 10;
const MAX_BYTES: u64 = 64 * 1024;

fn invalid() -> io::Error {
    io::Error::other("Recent directory preferences unavailable")
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Visit {
    pub(super) path: String,
    device: u64,
    file: u64,
    // Some filesystems can immediately reuse a deleted inode.
    created: Option<SystemTime>,
    // Visiting the same directory again invalidates an older Ctrl+D.
    visit: Uuid,
}

impl Visit {
    pub(super) fn new(root: &Path, directory: &Path) -> Option<Self> {
        let path = opencode_core::normalize_path(directory.strip_prefix(root).ok()?);
        let DirectoryId { device, file } = directory_id(directory).ok()?;
        let entry = Self {
            path,
            device,
            file,
            created: directory.symlink_metadata().ok()?.created().ok(),
            visit: Uuid::new_v4(),
        };
        entry.valid().then_some(entry)
    }

    fn valid(&self) -> bool {
        self.path.len() < MAX_QUERY && valid_relative(&self.path) && !self.visit.is_nil()
    }

    pub(super) fn matches(&self, directory: &Path) -> bool {
        directory_id(directory).is_ok_and(|id| id.device == self.device && id.file == self.file)
            && directory
                .symlink_metadata()
                .is_ok_and(|meta| meta.created().ok() == self.created)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    owner: String,
    rows: Vec<Visit>,
}

#[derive(Eq, PartialEq)]
struct Store {
    directory: PathBuf,
    name: String,
    owner: String,
}

impl Store {
    fn open(runtime: &Runtime) -> io::Result<Self> {
        let directory = preference_store::history_directory(runtime).ok_or_else(invalid)?;
        let profile = directory_id(&directory).map_err(|_| invalid())?;
        let root = &runtime.workspace_root;
        let project = directory_id(root).map_err(|_| invalid())?;
        let key = format!(
            "{}-{:x}-{:x}",
            workspace_hash(root),
            project.device,
            project.file
        );
        Ok(Self {
            directory,
            name: format!("tui-recent-directories-{key}.json"),
            owner: format!("{key}-{:x}-{:x}", profile.device, profile.file),
        })
    }

    fn read(&self) -> io::Result<History> {
        let Some(bytes) =
            preference_store::read_private(&self.directory.join(&self.name), MAX_BYTES)?
        else {
            return Ok(History {
                owner: self.owner.clone(),
                rows: Vec::new(),
            });
        };
        let history: History = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let rows = &history.rows;
        if history.owner != self.owner
            || rows.len() > LIMIT
            || rows.iter().enumerate().any(|(i, row)| {
                !row.valid()
                    || rows[..i]
                        .iter()
                        .any(|prev| prev.path == row.path || prev.visit == row.visit)
            })
        {
            return Err(invalid());
        }
        Ok(history)
    }
}

pub(super) fn load(runtime: &Runtime) -> Vec<Visit> {
    Store::open(runtime)
        .and_then(|store| store.read())
        .map(|history| history.rows)
        .unwrap_or_default()
}

fn lock(path: &Path) -> io::Result<StoreLock> {
    // Give another terminal time to complete its short atomic replacement.
    // A stuck lock must never hold the UI indefinitely.
    for _ in 0..6 {
        match StoreLock::acquire(path) {
            Err(error) if error.kind() == io::ErrorKind::Other => {
                std::thread::sleep(Duration::from_millis(4))
            }
            result => return result,
        }
    }
    StoreLock::acquire(path)
}

pub(super) fn update(
    runtime: &Runtime,
    current: impl Fn() -> bool,
    edit: impl FnOnce(&mut Vec<Visit>) -> Option<()>,
) -> io::Result<()> {
    let store = Store::open(runtime)?;
    let directory = WorkspaceDirectory::open(&store.directory).map_err(|_| invalid())?;
    let project = WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| invalid())?;
    let checked = || {
        directory.is_current()
            && project.is_current()
            && Store::open(runtime).is_ok_and(|live| live == store)
            && current()
    };
    let guard = lock(&store.directory.join(format!(".{}.lock", store.name)))?;
    preference_store::check_private(&guard.0)?;
    // Merge only the requested visit with the latest file under the lock.
    // In particular, never rewrite forgotten rows from a stale popup.
    let mut history = store.read()?;
    edit(&mut history.rows).ok_or_else(invalid)?;
    history.rows.truncate(LIMIT);
    let bytes = serde_json::to_vec(&history).map_err(|_| invalid())?;
    preference_store::replace_checked(&store.directory, &store.name, &bytes, MAX_BYTES, checked)
}
