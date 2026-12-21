//! Workspace-local terminal model choices. Never trust a stored name as a
//! route. The current provider and catalog must still match the chosen pair.
use opencode_storage::snapshots::workspace_hash;
use std::{io, path::PathBuf};

use super::{preference_store, Key, ModelSpec, StoreLock, MAX_BYTES};
use crate::{
    runtime::Runtime,
    tui::{app::workspace_host::directory_id, state::AppState},
    worktrees::WorkspaceDirectory,
};

const LIMIT: usize = 10;

fn invalid() -> io::Error {
    io::Error::other("Recent model preferences unavailable")
}

struct Store {
    directory: PathBuf,
    name: String,
}

impl Store {
    fn open(runtime: &Runtime) -> io::Result<Self> {
        let root = &runtime.workspace_root;
        let directory = preference_store::private_directory(runtime).ok_or_else(invalid)?;
        let id = directory_id(root).map_err(|_| invalid())?;
        let name = format!(
            "tui-recent-models-{}-{:x}-{:x}.json",
            workspace_hash(root),
            id.device,
            id.file
        );
        Ok(Self { directory, name })
    }

    fn read(&self) -> io::Result<Vec<Key>> {
        let Some(bytes) =
            preference_store::read_private(&self.directory.join(&self.name), MAX_BYTES)?
        else {
            return Ok(Vec::new());
        };
        let rows: Vec<Key> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if rows.len() > LIMIT || !rows.iter().all(Key::valid) {
            return Err(invalid());
        }
        Ok(rows)
    }
}

pub(in crate::tui) fn restore(state: &mut AppState, runtime: &Runtime) {
    let Ok(rows) = Store::open(runtime).and_then(|store| store.read()) else {
        return;
    };
    // A provider changed under an existing model id. A chat row alone
    // cannot disambiguate the old route. Do not seed a keyboard target.
    state.recent_models.retain(|id| {
        !rows.iter().any(|key| key.model == *id)
            || rows
                .iter()
                .any(|key| key.model == *id && state.catalog_models.iter().any(|m| key.matches(m)))
    });
    for key in rows.into_iter().rev() {
        if state.catalog_models.iter().any(|m| key.matches(m)) {
            state.remember_model(&key.model);
        }
    }
}

pub(in crate::tui) fn record(runtime: &Runtime, previous: &ModelSpec) -> io::Result<()> {
    let store = Store::open(runtime)?;
    let directory = WorkspaceDirectory::open(&store.directory).map_err(|_| invalid())?;
    let project = WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| invalid())?;
    let current = || {
        directory.is_current()
            && project.is_current()
            && Store::open(runtime)
                .is_ok_and(|live| live.directory == store.directory && live.name == store.name)
    };
    let path = store.directory.join(format!(".{}.lock", store.name));
    let lock = StoreLock::acquire(&path)?;
    preference_store::check_private(&lock.0)?;
    let mut rows = store.read()?;
    for model in [previous, &runtime.model] {
        if model.retired_replacement.is_some()
            || runtime.loaded.catalog.model(&model.id) != Some(model)
        {
            continue;
        }
        let key = Key {
            provider: model.provider.clone(),
            model: model.id.clone(),
        };
        if !key.valid() {
            return Err(invalid());
        }
        rows.retain(|old| *old != key);
        rows.insert(0, key);
    }
    rows.truncate(LIMIT);
    let bytes = serde_json::to_vec(&rows).map_err(|_| invalid())?;
    preference_store::replace_checked(&store.directory, &store.name, &bytes, MAX_BYTES, current)
}
