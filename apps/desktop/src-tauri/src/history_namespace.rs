//! A local handle for per-history browser state. The browser does not
//! choose a profile or receive a database name, path, or configuration.
use crate::{AppRuntime, DesktopOptions};
use opencode_integrations::config::ConfigPaths;
use std::{path::Path, sync::Arc};

const UNAVAILABLE: &str = "The selected local history is unavailable.";

pub(super) fn startup(
    active: Option<&ConfigPaths>,
    options: &DesktopOptions,
    workspace: &Path,
) -> Result<Option<String>, &'static str> {
    // Onboarding may be displayed before a provider or a database exists.
    // Explicit roots still take precedence over ambient host settings.
    if let Some(paths) = active.or(options.paths.as_ref()) {
        return resolve(paths);
    }
    if std::env::var_os("OPENCODE_RS_DB").is_none() {
        return Ok(None);
    }
    let paths = ConfigPaths::from_env(workspace).map_err(|_| UNAVAILABLE)?;
    resolve(&paths)?.map(Some).ok_or(UNAVAILABLE)
}

pub(super) fn resolve(paths: &ConfigPaths) -> Result<Option<String>, &'static str> {
    if paths.history_profile.is_none() {
        return Ok(None);
    }
    let selected = paths.history_database_path();
    paths
        .clone()
        .with_history_database(selected.as_os_str())
        .map_err(|_| UNAVAILABLE)?;
    let mut digest = blake3::Hasher::new_derive_key("TruongCode desktop local history v1");
    digest.update(selected.as_os_str().as_encoded_bytes());
    Ok(Some(digest.finalize().to_hex().to_string()))
}

#[tauri::command]
pub(crate) fn history_namespace(
    state: tauri::State<'_, Arc<AppRuntime>>,
) -> Result<Option<String>, &'static str> {
    state.history_namespace.clone()
}
