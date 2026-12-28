//! One private snapshot for the saved-account picker. Keep the opaque
//! provider revisions in the host, even when the public rows are unchanged.
use super::Runtime;
use opencode_integrations::config::{selectable_model_routes, AuthRevision, LoadedConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileGroup {
    pub provider_id: String,
    pub active: String,
    pub choices: Vec<String>,
    pub environment_override: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Profiles {
    pub(crate) rows: Vec<ProfileGroup>,
    pub(crate) revisions: BTreeMap<String, AuthRevision>,
}

pub(crate) fn read(runtime: &Runtime) -> Option<Profiles> {
    inspect(&runtime.loaded)
}

// An invalid neighbouring entry must not turn a padded or differently
// cased name into a second way of reaching a visible account.
fn ambiguous<'a>(names: impl Iterator<Item = &'a str>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    names
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|name| !seen.insert(name.clone()))
        .collect()
}

pub(crate) fn inspect(loaded: &LoadedConfig) -> Option<Profiles> {
    let store = loaded.auth_store();
    let auth = store.inspect()?;
    if !auth
        .providers
        .values()
        .any(|account| account.profile_names().len() > 1)
    {
        return None;
    }
    // A route must be selectable by its exact ID even when inactive or
    // retired siblings would otherwise hide an ambiguous declaration.
    let catalog = &loaded.catalog;
    let active: BTreeSet<_> = selectable_model_routes(catalog)
        .map(|route| route.provider.id.as_str())
        .collect();
    let mut blocked = ambiguous(catalog.providers.iter().map(|p| p.id.as_str()));
    blocked.extend(ambiguous(auth.providers.keys().map(String::as_str)));
    let mut rows = Vec::new();
    let mut revisions = BTreeMap::new();
    let mut guard = None;
    for provider in &catalog.providers {
        let id = &provider.id;
        let Some(account) = auth.providers.get(id) else {
            continue;
        };
        if provider.env_only
            || !active.contains(id.as_str())
            || blocked.contains(&id.to_ascii_lowercase())
            || !id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
            || store.validate_profile(id, id).is_err()
            || !store.valid_saved_profiles(id, account)
        {
            continue;
        }
        let names = account.profile_names();
        if names.len() < 2 || !ambiguous(names.iter().copied()).is_empty() {
            continue;
        }
        // Defer all remaining metadata inspection until a real group exists.
        if guard.is_none() {
            guard = Some(opencode_tui::cli::auth_label_check(loaded, &auth)?);
        }
        let Some(environment_override) = guard.as_ref()?(id, &names) else {
            continue;
        };
        rows.push(ProfileGroup {
            provider_id: id.clone(),
            active: account.active_profile().to_owned(),
            choices: names.into_iter().map(str::to_owned).collect(),
            environment_override,
        });
        revisions.insert(id.clone(), account.revision());
    }
    (!rows.is_empty()).then_some(Profiles { rows, revisions })
}
