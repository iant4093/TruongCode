//! User access to local session deliverables. Hosts establish session
//! ownership before using this store. No model or MCP connection is needed.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use opencode_integrations::config::ConfigPaths;
use opencode_tools::artifact::ArtifactStore;

use super::{Runtime, StoreEnvSecretProvider};

/// Conversation-specific outputs and remembered tab IDs. User preferences
/// and authentication continue to use the unmodified application data root.
pub(crate) fn history_data(paths: &ConfigPaths) -> PathBuf {
    match &paths.history_profile {
        Some(profile) => paths.data_dir.join("history-state").join(profile.name()),
        None => paths.data_dir.clone(),
    }
}

/// Provide the same live redaction for offline reads and model calls.
pub fn store(paths: &ConfigPaths, workspace: &Path) -> ArtifactStore {
    ArtifactStore::new(history_data(paths), workspace.to_owned())
        .with_env_secrets(Arc::new(StoreEnvSecretProvider::new(paths, workspace, &[])))
}

impl Runtime {
    /// Disablement stops model access. The user can still read past versions.
    pub fn artifact_store(&self) -> ArtifactStore {
        store(&self.loaded.paths, &self.workspace_root)
    }
}
