//! Change the trusted global preference without altering any server or
//! project definition. Only a live workbench can rebuild the idle runtime.
use super::{read_global_config_with_source, AppRuntime, SettingsOverview};
use crate::settings::language_servers::{edit, CHANGED, FAILED};
use std::sync::Arc;

impl AppRuntime {
    pub(crate) async fn set_lsp_navigation(
        self: &Arc<Self>,
        workspace: &str,
        enabled: bool,
    ) -> Result<SettingsOverview, String> {
        // Finish the guarded rebuild even if the original view closes.
        let app = Arc::clone(self);
        let workspace = workspace.to_owned();
        tokio::spawn(async move { app.save_lsp_navigation(&workspace, enabled).await })
            .await
            .map_err(|_| FAILED)?
    }

    async fn save_lsp_navigation(
        &self,
        workspace: &str,
        enabled: bool,
    ) -> Result<SettingsOverview, String> {
        const BUSY: &str = "Finish running chats before changing language navigation.";
        let runtime = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.to_owned());
            }
            let runtime = state.runtime.clone().ok_or(FAILED)?;
            if runtime.workspace_key != workspace {
                return Err(CHANGED.into());
            }
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            runtime
        };
        let result: Result<(), &'static str> = async {
            let path = &runtime.loaded.paths.global_config;
            let (previous, _) = read_global_config_with_source(path).map_err(|_| FAILED)?;
            let next = edit(previous.as_deref().unwrap_or_default(), enabled)?;
            if !runtime.handoff_settings_current() {
                return Err(CHANGED);
            }
            if let Some(text) = next {
                // The shared guarded commit compares the original bytes under
                // the terminal settings lock and rolls back failed reloads.
                self.rebuild_with_config(
                    &runtime,
                    previous.as_deref(),
                    Some(&text),
                    "language navigation",
                )
                .await
                .map_err(|_| FAILED)?;
            }
            Ok(())
        }
        .await;
        self.end_transition().await;
        result?;
        let overview = self.settings_overview().await.map_err(|_| FAILED)?;
        if overview.lsp_navigation_workspace.as_deref() != Some(workspace)
            || overview.lsp_navigation != Some(enabled)
        {
            return Err(CHANGED.into());
        }
        Ok(overview)
    }
}
