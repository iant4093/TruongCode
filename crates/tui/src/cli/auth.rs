//! `auth list` and `auth remove`: inspect and manage stored provider API keys
//! (T93).
//!
//! `auth list` reports every model-catalog provider (in catalog order) plus any
//! stored-only provider entry in `auth.toml`, with key **presence** and source
//! only: whether a key is stored in `auth.toml`, whether the provider's
//! environment variable (or a T7 alias) is set non-empty, which source
//! resolution would use, and whether a key is usable. Key values — and even
//! partial hints/fingerprints — are never read into the output.
//!
//! `auth remove <provider>` deletes one stored entry through
//! [`AuthStore::remove_api_key`](opencode_integrations::config::AuthStore::remove_api_key):
//! the rewrite is atomic, keeps mode `0600` on Unix and preserves every other
//! entry. Environment variables are never modified; when one is set the command
//! says so and exits `0` because the stored key was removed. Removing a
//! provider that has no stored entry is a clean error (exit `1`), as is an
//! unknown provider id with no stored entry.

pub(super) mod login;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, IsTerminal, Write};

use serde::Serialize;

use super::auth_picker::{choose, unique, Choice, Labels};
use opencode_core::model::ModelCatalog;
use opencode_integrations::config::{
    catalog_for, provider_auth_env_aliases, AuthFile, AuthProvider, ConfigPaths,
};

use crate::cli::{CliError, ListArgs};
use crate::runtime::{self, EXIT_SUCCESS};

/// One provider row of `auth list` (`--json` and the human table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthProviderRow {
    /// Provider id (catalog id, or a stored-only `auth.toml` key).
    pub provider: String,
    /// Canonical API-key environment variable from the catalog; `null` for a
    /// stored-only provider that is not in the catalog.
    pub env_var: Option<String>,
    /// Additional accepted environment variables (T7 aliases), in catalog order.
    pub env_aliases: Vec<String>,
    /// A non-empty key is stored for this provider in `auth.toml`.
    pub stored: bool,
    /// The canonical environment variable or an alias is set non-empty.
    pub env_set: bool,
    /// A key can be resolved from the environment or `auth.toml` (env first).
    pub usable: bool,
    /// `"env"`, `"auth.toml"` or `null` — the source resolution would pick.
    pub source: Option<String>,
    /// Saved profile labels with the selected name first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
}

/// `auth list --json` payload. Stable field names; never contains key material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthListPayload {
    /// `auth.toml` path reported for context only (never its contents).
    pub auth_path: String,
    /// Catalog providers (catalog order) followed by stored-only providers.
    pub providers: Vec<AuthProviderRow>,
}

/// A provider can have several named keys, but at most one effective
/// connection. An environment override never changes the saved selection.
#[derive(Serialize)]
struct ConnectedProvider<'a> {
    id: &'a str,
    name: &'a str,
    available: bool,
    connections: Vec<Connection<'a>>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Connection<'a> {
    Credential {
        id: &'a str,
        label: &'a str,
        method: &'static str,
        selected: bool,
        active: bool,
    },
    Env {
        name: &'a str,
        active: bool,
    },
}

fn variables(spec: &opencode_core::ProviderSpec) -> impl Iterator<Item = &str> {
    std::iter::once(spec.api_key_env.as_str())
        .chain(provider_auth_env_aliases(spec).iter().copied())
}

fn unavailable() -> CliError {
    CliError::Message(
        "Cannot display connections. Check your local provider and account settings.".into(),
    )
}

pub(super) fn connected(args: ListArgs) -> Result<i32, CliError> {
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let catalog = catalog_for(&paths).map_err(|_| unavailable())?;
    let store = paths.auth_store();
    let auth = store.load().map_err(|_| unavailable())?;
    // Capture only configured variables and their effective aliases. Keep
    // even shadowed values out of labels and diagnostics. No keychain reads.
    let mut environment = std::collections::BTreeMap::new();
    for variable in catalog.providers.iter().flat_map(variables) {
        if variable.contains(['=', '\0']) {
            return Err(unavailable());
        }
        if let Ok(value) = std::env::var(variable) {
            let value = zeroize::Zeroizing::new(value);
            if !value.trim().is_empty() {
                environment.insert(variable, value);
            }
        }
    }
    let public = |name: &str| {
        !name.is_empty()
            && name.len() <= 256
            && name.trim() == name
            && !name.chars().any(crate::reference::lines::unsafe_character)
            && !auth.contains_saved_key(name)
            && !environment
                .values()
                .any(|value| name.contains(value.trim()))
    };
    let ids = catalog
        .providers
        .iter()
        .map(|spec| spec.id.as_str())
        .chain(auth.providers.keys().map(String::as_str));
    let mut listed = BTreeSet::new();
    let mut providers = Vec::new();
    for id in ids {
        if !listed.insert(id) {
            continue;
        }
        let spec = catalog.provider(id);
        let available = spec.is_some();
        let variable =
            spec.and_then(|provider| variables(provider).find(|key| environment.contains_key(key)));
        let mut connections = Vec::new();
        if let Some(account) = auth.providers.get(id) {
            for name in profile_choices(account)? {
                if !account.has_profile_key(name) {
                    continue;
                }
                if !public(name)
                    || crate::tui::sensitive_line(name)
                    || store.validate_profile(id, name).is_err()
                {
                    return Err(unavailable());
                }
                let selected = name == account.active_profile();
                connections.push(Connection::Credential {
                    id: name,
                    label: name,
                    method: "key",
                    selected,
                    active: available && selected && variable.is_none(),
                });
            }
        }
        if let Some(name) = variable {
            if !public(name)
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            {
                return Err(unavailable());
            }
            connections.push(Connection::Env { name, active: true });
        }
        if connections.is_empty() {
            continue;
        }
        if !public(id) || crate::tui::sensitive_line(id) {
            return Err(unavailable());
        }
        providers.push(ConnectedProvider {
            id,
            name: id,
            available,
            connections,
        });
    }
    if args.json {
        return super::print_json_listing(&providers);
    }
    if providers.is_empty() {
        return super::print_listing(|out| writeln!(out, "No authenticated providers."));
    }
    let mut rows = Vec::new();
    for provider in providers {
        for connection in provider.connections {
            let (account, source, state) = match connection {
                Connection::Env { name, .. } => (name, "environment", "active"),
                Connection::Credential {
                    label,
                    selected,
                    active,
                    ..
                } => {
                    let state = match (provider.available, selected, active) {
                        (false, true, _) => "selected, unavailable",
                        (false, false, _) => "unavailable",
                        (_, _, true) => "selected, active",
                        (_, true, false) => "selected, overridden",
                        _ => "inactive",
                    };
                    (label, "stored", state)
                }
            };
            rows.push(vec![
                provider.id.to_owned(),
                account.to_owned(),
                source.to_owned(),
                state.to_owned(),
            ]);
        }
    }
    let table = super::render_table(&["PROVIDER", "ACCOUNT", "SOURCE", "STATUS"], &rows);
    super::print_listing(|out| write!(out, "{table}"))
}

fn env_present(name: &str) -> bool {
    std::env::var(name)
        .map(|value| !value.trim().is_empty())
        .unwrap_or(false)
}

/// `opencode-rs auth list [--json]`.
pub async fn list_command(args: ListArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let catalog = catalog_for(&paths)?;
    let auth = paths.auth_store().load()?;
    let profiles = |provider: &str| -> Vec<String> {
        auth.providers
            .get(provider)
            .map(|entry| {
                entry
                    .profile_names()
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut providers: Vec<AuthProviderRow> = Vec::new();
    let mut listed: BTreeSet<String> = BTreeSet::new();
    for spec in &catalog.providers {
        listed.insert(spec.id.clone());
        let aliases: Vec<String> = provider_auth_env_aliases(spec)
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let env_set =
            env_present(&spec.api_key_env) || aliases.iter().any(|name| env_present(name));
        let stored = auth
            .providers
            .get(&spec.id)
            .is_some_and(|entry| !entry.api_key.trim().is_empty());
        let (usable, source) = if env_set {
            (true, Some("env"))
        } else if stored {
            (true, Some("auth.toml"))
        } else {
            (false, None)
        };
        providers.push(AuthProviderRow {
            provider: spec.id.clone(),
            profiles: profiles(&spec.id),
            env_var: Some(spec.api_key_env.clone()),
            env_aliases: aliases,
            stored,
            env_set,
            usable,
            source: source.map(str::to_owned),
        });
    }
    // Stored entries that are not in the current catalog stay visible (and
    // removable) instead of disappearing silently.
    for (provider, entry) in &auth.providers {
        if listed.contains(provider) {
            continue;
        }
        let stored = !entry.api_key.trim().is_empty();
        providers.push(AuthProviderRow {
            provider: provider.clone(),
            profiles: profiles(provider),
            env_var: None,
            env_aliases: Vec::new(),
            stored,
            env_set: false,
            usable: stored,
            source: stored.then(|| "auth.toml".to_owned()),
        });
    }
    let payload = AuthListPayload {
        auth_path: paths.auth_file.display().to_string(),
        providers,
    };
    if args.json {
        return super::print_json_listing(&payload);
    }
    super::print_listing(|out| write!(out, "{}", format_auth_table(&payload)))
}

fn format_auth_table(payload: &AuthListPayload) -> String {
    let auth_path = super::display::label(&payload.auth_path);
    if payload.providers.is_empty() {
        return format!("No providers found in the model catalog.\nAuth file: {auth_path}\n");
    }
    let headers = [
        "PROVIDER", "ENV VAR", "STORED", "ENV SET", "USABLE", "SOURCE",
    ];
    let rows: Vec<Vec<String>> = payload
        .providers
        .iter()
        .map(|row| {
            let mut env_label = row.env_var.clone().unwrap_or_else(|| "-".to_owned());
            if !row.env_aliases.is_empty() {
                env_label.push_str(&format!(" (or {})", row.env_aliases.join(", ")));
            }
            vec![
                row.provider.clone(),
                env_label,
                yes_no(row.stored).to_owned(),
                yes_no(row.env_set).to_owned(),
                yes_no(row.usable).to_owned(),
                row.source.clone().unwrap_or_else(|| "-".to_owned()),
            ]
        })
        .collect();
    let mut output = super::render_table(&headers, &rows);
    for row in &payload.providers {
        if row.profiles.is_empty() {
            continue;
        }
        let labels = row
            .profiles
            .iter()
            .map(|name| super::display::label(name))
            .collect::<Vec<_>>();
        output.push_str(&format!(
            "\n{} saved profiles (selected first)  {}\n",
            super::display::label(&row.provider),
            labels.join(", ")
        ));
    }
    output.push_str(&format!("\nAuth file: {auth_path}\n"));
    output.push_str(
        "Key values are never printed. Store one with `opencode-rs auth set <provider>`; remove a stored key with `opencode-rs auth remove <provider>` (environment variables are untouched).\n",
    );
    output
}

fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal()
}

fn profile_choices(entry: &AuthProvider) -> Result<Vec<&str>, CliError> {
    let names = entry.profile_names();
    // The active account comes first. A hand-edited file could also name
    // it in the map of inactive accounts, making either action ambiguous.
    if names
        .iter()
        .skip(1)
        .any(|name| *name == entry.active_profile())
    {
        return Err(CliError::Message(
            "Ambiguous saved profile name. Check auth.toml.".into(),
        ));
    }
    Ok(names)
}

pub(super) fn label<'a>(auth: &AuthFile, text: &'a str) -> Cow<'a, str> {
    if auth.contains_saved_key(text) || crate::tui::sensitive_line(text) {
        Cow::Borrowed("(private)")
    } else {
        super::display::label(text)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Login,
    Saved,
    RemoveAll,
}

pub(super) fn provider_id(
    requested: Option<&str>,
    auth: &AuthFile,
    catalog: Option<&ModelCatalog>,
    target: Target,
) -> Result<String, CliError> {
    let configured = || {
        catalog
            .into_iter()
            .flat_map(|c| c.providers.iter().map(|p| p.id.as_str()))
    };
    let saved = || auth.providers.keys().map(String::as_str);
    let mut names: Vec<_> = match target {
        Target::Login => configured().collect(),
        Target::Saved | Target::RemoveAll => saved().collect(),
    };
    names.sort_unstable();
    let name = if let Some(requested) = requested {
        requested.trim()
    } else {
        if names.is_empty() {
            return Err(CliError::Message("No eligible providers found.".into()));
        }
        let choices: Vec<_> = names
            .iter()
            .map(|name| Choice {
                name,
                hint: if target == Target::Login && auth.providers.contains_key(*name) {
                    " (saved)"
                } else {
                    ""
                },
                private: auth.contains_saved_key(name),
            })
            .collect();
        let labels = Labels {
            title: if target == Target::Login {
                "Choose a provider"
            } else {
                "Provider with saved keys"
            },
            prompt: "Provider number or ID",
            empty: "No providers found",
            invalid_number: "Choose a provider from the list.",
        };
        let selected =
            choose(labels, &choices)?.ok_or_else(|| CliError::Message("Cancelled.".into()))?;
        names[selected]
    };
    if name.is_empty() {
        return Err(CliError::Message("provider id must not be empty".into()));
    }
    let resolved = unique(names.iter().copied(), name)?.unwrap_or(name);
    if target == Target::RemoveAll {
        return Ok(name.to_owned());
    }
    // Never let a case fallback target a different catalog-only or stored-only ID.
    if resolved != name
        && saved()
            .chain(configured())
            .any(|id| id != resolved && id.trim().eq_ignore_ascii_case(name))
    {
        return Err(CliError::Message(
            "Ambiguous saved provider ID. Use the exact spelling.".into(),
        ));
    }
    Ok(resolved.to_owned())
}

pub(super) fn reviewed_catalog(
    paths: &ConfigPaths,
    catalog: &ModelCatalog,
    requested: Option<&str>,
    selected: &str,
    target: Target,
) -> Result<(), CliError> {
    if !catalog_for(paths).is_ok_and(|fresh| fresh.providers == catalog.providers) {
        return Err(CliError::Message(
            "The provider catalog changed. Review it again.".into(),
        ));
    }
    // Another account can appear with the requested spelling while a
    // folded match is on screen. An explicit exact ID always wins.
    if requested.is_some_and(|id| id.trim() != selected) {
        let current = paths.auth_store().load()?;
        if provider_id(requested, &current, Some(catalog), target)? != selected {
            return Err(CliError::Message(
                "The saved provider profile changed. Review it again.".into(),
            ));
        }
    }
    Ok(())
}

fn pick_profile<'a>(names: &[&'a str], auth: &AuthFile) -> Result<&'a str, CliError> {
    let choices: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| Choice {
            name,
            hint: if i == 0 { " (selected)" } else { "" },
            private: auth.contains_saved_key(name),
        })
        .collect();
    let labels = Labels {
        title: "Choose a profile",
        prompt: "Choose a profile number",
        empty: "No profiles found",
        invalid_number: "No profile selected.",
    };
    let selected =
        choose(labels, &choices)?.ok_or_else(|| CliError::Message("Cancelled.".into()))?;
    Ok(names[selected])
}

fn named_profile<'a>(names: &[&'a str], name: &str) -> Result<&'a str, CliError> {
    unique(names.iter().copied(), name)?
        .ok_or_else(|| CliError::Message("No such saved profile. See auth list.".into()))
}

fn confirm_logout(provider: &str, name: &str) -> Result<(), CliError> {
    eprint!(
        "Remove saved profile {} for {}? [y/N] ",
        super::display::label(name),
        super::display::label(provider)
    );
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    if !matches!(line.trim().to_ascii_lowercase().as_str(), "yes" | "y") {
        return Err(CliError::Message("Cancelled.".into()));
    }
    Ok(())
}

pub(super) fn switch_command(
    provider: Option<String>,
    name: Option<String>,
) -> Result<i32, CliError> {
    if (provider.is_none() || name.is_none()) && !interactive() {
        return Err(CliError::Message(
            "Supply a provider ID and profile name. See auth list.".into(),
        ));
    }
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let catalog = catalog_for(&paths)?;
    let store = paths.auth_store();
    // Keep both pickers and the final write tied to one account snapshot.
    let auth = store.load()?;
    let requested = provider.as_deref();
    let provider = provider_id(requested, &auth, Some(&catalog), Target::Saved)?;
    let provider = provider.as_str();
    let entry = auth
        .providers
        .get(provider)
        .ok_or_else(|| CliError::Message("No saved profiles for that provider.".into()))?;
    let revision = entry.revision();
    let names = profile_choices(entry)?;
    let profile = match name.as_deref() {
        Some(profile) => named_profile(&names, profile)?,
        None => pick_profile(&names, &auth)?,
    };
    reviewed_catalog(&paths, &catalog, requested, provider, Target::Saved)?;
    store.switch_profile_if_current(provider, profile, &revision)?;
    println!(
        "Selected {} for {}.",
        label(&auth, profile),
        label(&auth, provider)
    );
    if let Some(name) = first_present_env(&catalog, provider) {
        println!("Environment variable {name} still takes precedence.");
    }
    Ok(EXIT_SUCCESS)
}

pub(super) fn logout_command(
    provider: Option<String>,
    profile: Option<&str>,
) -> Result<i32, CliError> {
    remove(provider, Removal::Profile(profile))
}

fn yes_no(flag: bool) -> &'static str {
    if flag {
        "yes"
    } else {
        "no"
    }
}

/// `opencode-rs auth remove <provider>`.
pub async fn remove_command(provider: &str) -> Result<i32, CliError> {
    remove(Some(provider.to_owned()), Removal::All)
}

enum Removal<'a> {
    Profile(Option<&'a str>),
    All,
}

fn remove(provider: Option<String>, removal: Removal<'_>) -> Result<i32, CliError> {
    let pick_provider = provider.is_none();
    if pick_provider && !interactive() {
        return Err(CliError::Message(
            "Supply a provider ID when running without a terminal.".into(),
        ));
    }
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    // A named logout works even when a local catalog needs repair.
    let catalog = match removal {
        Removal::Profile(Some(_)) => catalog_for(&paths).ok(),
        _ => Some(catalog_for(&paths)?),
    };
    let store = paths.auth_store();
    let auth = store.load()?;
    let target = if matches!(removal, Removal::All) {
        Target::RemoveAll
    } else {
        Target::Saved
    };
    let requested = provider.as_deref();
    let provider = provider_id(requested, &auth, catalog.as_ref(), target)?;
    let provider = provider.as_str();
    let Some(entry) = auth.providers.get(provider) else {
        let Some(catalog) = catalog.as_ref() else {
            return Err(CliError::Message(
                "No such saved profile. See auth list.".into(),
            ));
        };
        if catalog.provider(provider).is_none() {
            let mut available: Vec<&str> = catalog
                .providers
                .iter()
                .map(|spec| spec.id.as_str())
                .collect();
            available.sort_unstable();
            let available = if available.is_empty() {
                "none".to_owned()
            } else {
                available.join(", ")
            };
            return Err(CliError::Message(format!(
                "unknown provider `{provider}`: not present in the model catalog and no stored key was found (available: {available})"
            )));
        }
        let mut message = format!(
            "no stored API key for provider `{provider}` in {}; nothing to remove",
            store.path().display()
        );
        if let Some(env_name) = first_present_env(catalog, provider) {
            message.push_str(&format!(
                " (the environment variable {env_name} is set and is not managed by auth.toml)"
            ));
        }
        return Err(CliError::Message(message));
    };
    let revision = entry.revision();
    match removal {
        Removal::Profile(name) => {
            let names = profile_choices(entry)?;
            let profile = match name {
                Some(name) => named_profile(&names, name)?,
                None if names.len() == 1 => entry.active_profile(),
                None if interactive() => pick_profile(&names, &auth)?,
                None => {
                    return Err(CliError::Message(
                        "Multiple saved profiles. Supply a profile name or use --profile.".into(),
                    ))
                }
            };
            if names.len() > 1 && profile == entry.active_profile() {
                return Err(CliError::Message(
                    "Switch to another profile before removing the active one.".into(),
                ));
            }
            if (pick_provider || name.is_none()) && interactive() {
                confirm_logout(&label(&auth, provider), &label(&auth, profile))?;
            }
            if let Some(catalog) = &catalog {
                reviewed_catalog(&paths, catalog, requested, provider, target)?;
            }
            store.remove_profile_if_current(provider, profile, &revision)?;
            println!(
                "Removed saved profile {} for {}.",
                label(&auth, profile),
                label(&auth, provider)
            );
        }
        Removal::All => {
            store.remove_api_key_if_current(provider, &revision)?;
            println!(
                "Removed stored API key for provider `{}` from {}.",
                super::display::label(provider),
                super::display::label(&store.path().to_string_lossy())
            );
        }
    }
    if let Some(env_name) = catalog
        .as_ref()
        .and_then(|catalog| first_present_env(catalog, provider))
    {
        println!("Environment variable {env_name} is still set and was not changed.");
    }
    Ok(EXIT_SUCCESS)
}

/// First set non-empty environment variable for `provider` (canonical or alias).
fn first_present_env(catalog: &opencode_core::ModelCatalog, provider: &str) -> Option<String> {
    let spec = catalog.provider(provider)?;
    if env_present(&spec.api_key_env) {
        return Some(spec.api_key_env.clone());
    }
    provider_auth_env_aliases(spec)
        .iter()
        .find(|name| env_present(name))
        .map(|name| (*name).to_owned())
}
