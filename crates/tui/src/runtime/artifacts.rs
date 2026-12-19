//! User access to local session deliverables. Hosts establish session
//! ownership before using this store. No model or MCP connection is needed.

use std::path::Path;
use std::sync::Arc;

use opencode_integrations::config::ConfigPaths;
use opencode_integrations::env_secrets::EnvSecretStore;
use opencode_tools::artifact::ArtifactStore;

use super::{Runtime, StoreEnvSecretProvider};

/// Provide the same live redaction for offline reads and model calls.
pub fn store(paths: &ConfigPaths, workspace: &Path) -> ArtifactStore {
    ArtifactStore::new(paths.data_dir.clone(), workspace.to_owned()).with_env_secrets(Arc::new(
        StoreEnvSecretProvider {
            store: EnvSecretStore::from_paths(paths),
            workspace_root: workspace.to_owned(),
        },
    ))
}

impl Runtime {
    /// Disablement stops model access. The user can still read past versions.
    pub fn artifact_store(&self) -> ArtifactStore {
        store(&self.loaded.paths, &self.workspace_root)
    }
}
