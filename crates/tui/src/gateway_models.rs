//! One public catalog review, shared by desktop and terminal clients.
//! A review can add exactly one displayed route to the optional user
//! overlay. It has no authority to change an endpoint, account or default.

use crate::{
    runtime::canonicalize_workspace,
    tui::{commit_preference_change, global_settings::GlobalFile},
    worktrees::WorkspaceDirectory,
};
use opencode_core::ModelCatalog;
use opencode_integrations::config::{
    catalog_from_source,
    discovery::Preview,
    gateway_models::{choices, Candidate, Choices, Gateway},
    ConfigPaths,
};
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

pub(crate) const MAX_CATALOG_BYTES: u64 = 8 * 1024 * 1024;
const CHANGED: &str = "The workspace or model catalog changed. Find models again.";
const UNAVAILABLE: &str = "Public models are unavailable for this provider or model catalog.";
const FETCH: &str = "Could not load the public model list. Check the connection and try again.";
const ROLLBACK: &str = "The model catalog changed during reload. Check Settings before retrying.";

pub struct Request {
    paths: ConfigPaths,
    workspace: WorkspaceDirectory,
    file: GlobalFile,
    catalog: ModelCatalog,
    gateway: Gateway,
}

pub struct Review {
    request: Request,
    choices: Choices,
}

/// An exact compare-and-swap receipt. Keep it through the runtime reload.
/// A successful reload needs no additional disk write.
pub struct InstalledModel {
    request: Request,
    id: String,
    source: Zeroizing<String>,
    catalog: ModelCatalog,
}

impl Request {
    pub fn capture(
        paths: &ConfigPaths,
        current: &ModelCatalog,
        provider: &str,
    ) -> Result<Self, &'static str> {
        let gateway = Gateway::from_catalog(current, provider).ok_or(UNAVAILABLE)?;
        let root = canonicalize_workspace(&paths.workspace_root).map_err(|_| CHANGED)?;
        let workspace = WorkspaceDirectory::open(&root).map_err(|_| CHANGED)?;
        let file = GlobalFile::open_models(paths).map_err(|_| UNAVAILABLE)?;
        let catalog = catalog_from_source(paths, file.catalog_text()?).map_err(|_| CHANGED)?;
        if &catalog != current {
            return Err(CHANGED);
        }
        Ok(Self {
            paths: paths.clone(),
            workspace,
            file,
            catalog,
            gateway,
        })
    }

    fn matches(&self, expected: Option<&str>) -> bool {
        self.workspace.is_current()
            && canonicalize_workspace(&self.paths.workspace_root).is_ok_and(|root| {
                WorkspaceDirectory::open(&root).is_ok_and(|current| current == self.workspace)
            })
            && self.file.catalog_matches(&self.paths, expected)
    }

    /// Never consult a saved credential or accept a URL from the view.
    pub async fn fetch(self) -> Result<Review, &'static str> {
        if !self.matches(self.file.catalog_text()?) {
            return Err(CHANGED);
        }
        let preview = self
            .gateway
            .fetch(&self.paths.workspace_root)
            .await
            .map_err(|_| FETCH)?;
        self.project(preview)
    }

    /// Project a completed public listing against the original local
    /// catalog. The transport and the file write are separate operations.
    pub fn project(self, preview: Preview) -> Result<Review, &'static str> {
        if !self.matches(self.file.catalog_text()?) {
            return Err(CHANGED);
        }
        let choices = choices(&self.catalog, self.gateway, preview);
        Ok(Review {
            request: self,
            choices,
        })
    }
}

impl Review {
    pub fn provider(&self) -> &'static str {
        self.request.gateway.provider()
    }
    pub fn models(&self) -> &[Candidate] {
        &self.choices.models
    }
    pub fn omitted(&self) -> usize {
        self.choices.omitted
    }
    pub fn current(&self, paths: &ConfigPaths, catalog: &ModelCatalog) -> bool {
        let request = &self.request;
        paths == &request.paths
            && catalog == &request.catalog
            && request
                .file
                .catalog_text()
                .is_ok_and(|text| request.matches(text))
    }

    /// Consume the receipt even when the choice was stale. No other
    /// model fields, selector, prices or limits are accepted from the UI.
    pub fn install(self, remote: &str) -> Result<InstalledModel, &'static str> {
        let request = self.request;
        let selection = self
            .choices
            .models
            .iter()
            .find(|m| m.model().id == remote)
            .ok_or(CHANGED)?;
        let path = request.paths.user_model_catalog();
        let previous = request.file.catalog_text()?;
        let source =
            Zeroizing::new(selection.edited_catalog(&request.paths, previous, &request.catalog)?);
        if source.len() as u64 > MAX_CATALOG_BYTES {
            return Err("The user model catalog would exceed 8 MiB.");
        }
        let catalog = catalog_from_source(&request.paths, Some(&source)).map_err(|_| CHANGED)?;
        if !request.matches(previous) {
            return Err(CHANGED);
        }
        commit_preference_change(&path, previous, Some(&source))?;
        Ok(InstalledModel {
            request,
            id: selection.local_id().to_owned(),
            source,
            catalog,
        })
    }
}

impl InstalledModel {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn catalog(&self) -> &ModelCatalog {
        &self.catalog
    }
    pub fn current(&self) -> bool {
        self.request.matches(Some(&self.source))
    }

    pub fn rollback(self) -> Result<(), &'static str> {
        let request = self.request;
        // The checkout may have disappeared during startup. Revert only
        // the exact bytes we wrote in the same global directory.
        if !request
            .file
            .catalog_matches(&request.paths, Some(&self.source))
        {
            return Err(ROLLBACK);
        }
        commit_preference_change(
            &request.paths.user_model_catalog(),
            Some(&self.source),
            request.file.catalog_text()?,
        )
        .map_err(|_| ROLLBACK)
    }
}
