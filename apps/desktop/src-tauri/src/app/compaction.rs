//! Applying compaction settings may change which provider receives a chat.
//! Only the main workbench can commit the exact reviewed global preferences.

use super::{AppRuntime, SettingsOverview};
use crate::dto::CompactionSettings;
use crate::settings::compaction::{edit, CHANGED, FAILED, INVALID};

fn read(path: &std::path::Path) -> Result<Option<String>, &'static str> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(FAILED),
    }
}

impl AppRuntime {
    pub(crate) async fn set_compaction(
        &self,
        workspace_path: &str,
        mut expected: CompactionSettings,
        mut settings: CompactionSettings,
    ) -> Result<SettingsOverview, String> {
        const BUSY: &str = "Finish running chats before changing compaction settings.";
        let runtime = {
            let mut state = self.inner.lock().await;
            if !state.idle_for_maintenance() || state.aside.is_some() {
                return Err(BUSY.to_owned());
            }
            let runtime = state.runtime.clone().ok_or(FAILED)?;
            if workspace_path != runtime.workspace_key {
                return Err(CHANGED.to_owned());
            }
            Self::claim_idle_transition(&mut state, &[], BUSY)?;
            runtime
        };
        let result: Result<(), &'static str> = async {
            let path = &runtime.loaded.paths.global_config;
            let previous = read(path)?;
            crate::settings::compaction::bind_native(&runtime, &mut expected, &mut settings)?;
            let changed_model = (expected.model != settings.model)
                .then(|| settings.model.clone())
                .flatten();
            let next = edit(previous.as_deref().unwrap_or_default(), expected, settings)?;
            // Verify provider identity against the loaded catalog too. An
            // unchanged unavailable setting can still be cleared or retained.
            if !runtime.handoff_settings_current() {
                return Err(CHANGED);
            }
            if let Some(id) = changed_model {
                let choice = runtime.loaded.resolve_model(&id).map_err(|_| INVALID)?;
                if choice.model.id != id
                    || choice.model.retired_replacement.is_some()
                    || runtime
                        .loaded
                        .resolve_api_key_for_provider(&choice.provider.id)
                        .is_err()
                {
                    return Err("Choose an available model or Automatic before saving.");
                }
            }
            let Some(next) = next else {
                return Ok(());
            };
            if read(path)? != previous {
                return Err(CHANGED);
            }
            self.rebuild_with_config(
                &runtime,
                previous.as_deref(),
                Some(&next),
                "compaction settings",
            )
            .await
            .map_err(|_| FAILED)
        }
        .await;
        self.end_transition().await;
        result?;
        self.settings_overview()
            .await
            .map_err(|_| FAILED.to_owned())
    }
}
