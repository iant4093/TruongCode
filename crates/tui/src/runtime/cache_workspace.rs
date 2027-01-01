//! Model validation precedes opening the history database. A prepared
//! adapter can look up related cache groups only once the host has
//! activated this exact workspace. Never open a default database here.

use opencode_storage::repository::SqliteRepository;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use uuid::Uuid;

pub(super) struct ProviderWorkspace {
    root: PathBuf,
    owner: Arc<OnceLock<(SqliteRepository, String)>>,
}

impl ProviderWorkspace {
    pub(super) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            owner: Arc::default(),
        }
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn active(root: &Path, repository: &SqliteRepository) -> Self {
        let workspace = Self::new(root);
        workspace.bind(repository);
        workspace
    }

    pub(super) fn bind(&self, repository: &SqliteRepository) {
        self.owner.get_or_init(|| {
            (
                repository.clone(),
                opencode_core::normalize_path(&self.root),
            )
        });
    }

    pub(super) fn lookup(&self) -> impl Fn(Uuid) -> Option<Uuid> + Send + Sync + 'static {
        let owner = self.owner.clone();
        move |id| {
            let (repository, workspace) = owner.get()?;
            repository.prompt_cache_group(id, workspace)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_storage::repository::NewSession;

    #[test]
    fn cache_workspace_waits_for_activation_and_keeps_its_own_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let key = opencode_core::normalize_path(root);
        let first = SqliteRepository::open_in_memory().unwrap();
        let second = SqliteRepository::open_in_memory().unwrap();
        let spec = NewSession::new(&key, "demo");
        let original = first.create_session(&spec).unwrap();
        let peer = second.create_session(&spec).unwrap();
        let prepared = ProviderWorkspace::new(root);
        let lookup = prepared.lookup();
        assert_eq!(lookup(original.id), None);
        prepared.bind(&first);
        assert_eq!(lookup(original.id), Some(original.id));
        prepared.bind(&second);
        assert_eq!(lookup(peer.id), None);
        assert_eq!(lookup(original.id), Some(original.id));
        let switched = ProviderWorkspace::active(root, &second).lookup();
        assert_eq!(switched(peer.id), Some(peer.id));
        assert_eq!(switched(original.id), None);
        let child = first
            .create_session(&NewSession::new(&key, "child").with_parent_id(original.id))
            .unwrap();
        let copied = first
            .fork_session_copy(&original, "copy", None, false)
            .unwrap()
            .session;
        assert_eq!(lookup(child.id), Some(original.id));
        assert_eq!(lookup(copied.id), Some(original.id));
        let other = opencode_core::normalize_path(&root.join("other"));
        first.move_session_to_workspace(copied.id, &other).unwrap();
        assert_eq!(lookup(copied.id), None);
        assert_eq!(
            ProviderWorkspace::active(&root.join("other"), &first).lookup()(copied.id),
            Some(copied.id)
        );
        assert!(std::fs::read_dir(root).unwrap().next().is_none());
    }
}
