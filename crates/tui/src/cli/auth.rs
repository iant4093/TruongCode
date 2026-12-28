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

pub(super) mod browse;
pub(super) mod login;
mod logout;
pub(super) mod mcp_login;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, IsTerminal, Write};

use serde::Serialize;

use super::auth_picker::{choose, choose_account, unique, AccountField, Choice, Labels};
use super::stats::layout::{cells, columns, line, wrap};
use opencode_core::model::ModelCatalog;
use opencode_integrations::config::{
    catalog_for, provider_auth_env_aliases, AuthFile, AuthProvider, AuthStore, ConfigPaths,
};

use crate::cli::{mcp_add, mcp_auth, CliError, ListArgs};
use crate::runtime;
use opencode_integrations::mcp::OAuthTokenStore;

const ENV_ONLY:&str="This provider uses environment credentials only. Saved profiles cannot be selected or updated.";

fn provider_hint(saved: bool, active: bool, env_only: bool) -> &'static str {
    match (saved, active, env_only) {
        (_, true, true) => " (env only, active)",
        (_, false, true) => " (env only, missing)",
        (true, true, false) => " (saved + env)",
        (false, true, false) => " (env active)",
        (true, false, false) => " (saved)",
        (false, false, false) => "",
    }
}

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
    /// The catalog disables saved credentials for this provider. Older
    /// profiles are shown for cleanup only.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub env_only: bool,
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
    id: Cow<'a, str>,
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

/// Label and revision checks return fixed messages. The enclosing file
/// path can itself contain private data and is unnecessary for those errors.
pub(super) fn profile_error(error: super::ConfigError) -> CliError {
    match error {
        super::ConfigError::Invalid { message, .. } => CliError::Message(message),
        other => other.into(),
    }
}

/// Only effective catalog bindings drive status. Unlisted API keys and
/// shadowed values are also private when rendering account labels.
#[derive(Default)]
pub(super) struct Environment<'a> {
    bindings: std::collections::BTreeMap<&'a str, zeroize::Zeroizing<String>>,
    unlisted: Vec<zeroize::Zeroizing<String>>,
}

impl<'a> Environment<'a> {
    pub(super) fn capture(catalog: &'a ModelCatalog) -> Result<Self, CliError> {
        let mut bindings = std::collections::BTreeMap::new();
        for variable in catalog.providers.iter().flat_map(variables) {
            if variable.contains(['=', '\0']) {
                return Err(unavailable());
            }
            if let Ok(value) = std::env::var(variable) {
                let value = zeroize::Zeroizing::new(value);
                if !value.trim().is_empty() {
                    bindings.insert(variable, value);
                }
            }
        }
        // Discard the names so these values cannot be used to infer
        // provider availability or select a login method.
        let unlisted = std::env::vars_os()
            .filter(|(name, value)| {
                name.to_string_lossy()
                    .to_ascii_uppercase()
                    .ends_with("_API_KEY")
                    && name
                        .to_str()
                        .and_then(|name| bindings.get(name))
                        .is_none_or(|known| value.to_str() != Some(known.as_str()))
            })
            .filter_map(|(_, value)| value.into_string().ok().map(zeroize::Zeroizing::new))
            .filter(|value| !value.trim().is_empty())
            .collect();
        Ok(Self { bindings, unlisted })
    }

    fn source<'b>(&self, spec: &'b opencode_core::ProviderSpec) -> Option<&'b str> {
        variables(spec).find(|key| self.bindings.contains_key(key))
    }

    pub(super) fn active(&self, catalog: &ModelCatalog, id: &str) -> bool {
        catalog
            .provider(id)
            .and_then(|spec| self.source(spec))
            .is_some()
    }

    pub(super) fn private(&self, auth: &AuthFile, text: &str) -> bool {
        auth.contains_saved_key(text)
            || self
                .bindings
                .values()
                .chain(&self.unlisted)
                .any(|value| text.contains(value.trim()))
    }

    fn public(&self, auth: &AuthFile, name: &str) -> bool {
        name.len() <= 256 && super::auth_picker::public_name(name) && !self.private(auth, name)
    }

    fn public_profile(&self, auth: &AuthFile, store: &AuthStore, id: &str, name: &str) -> bool {
        self.public(auth, name) && store.validate_profile(id, name).is_ok()
    }

    /// Login labels become public in both the chooser and account listings.
    /// Check all saved and environment keys, including inactive alternatives.
    pub(super) fn validate_login_profile(
        &self,
        auth: &AuthFile,
        store: &AuthStore,
        id: &str,
        name: &str,
    ) -> Result<(), CliError> {
        store.validate_profile(id, name).map_err(profile_error)?;
        if !self.public(auth, name) {
            return Err(CliError::Message(
                "Choose a public profile name without credential material.".into(),
            ));
        }
        Ok(())
    }

    // Canonical bindings and aliases routinely contain API_KEY. Validate
    // them as variable names while still rejecting actual key material.
    fn public_variable(&self, auth: &AuthFile, name: &str) -> bool {
        !name.is_empty()
            && name.len() <= 256
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !self.private(auth, name)
    }

    fn source_label<'b>(
        &self,
        auth: &AuthFile,
        catalog: &'b ModelCatalog,
        id: &str,
    ) -> Option<&'b str> {
        let name = self.source(catalog.provider(id)?)?;
        Some(if self.public_variable(auth, name) {
            name
        } else {
            "(private)"
        })
    }

    // The writer compares just the selected provider. An independent edit
    // can make a formerly public label private while a picker is open.
    fn switch_receipt(
        &self,
        before: &AuthFile,
        store: &AuthStore,
        provider: &str,
        profile: &str,
        variable: Option<&str>,
    ) -> String {
        let detail = store.inspect().and_then(|current| {
            let selected = current.providers.get(provider)?;
            if selected.active_profile() != profile
                || !selected.has_usable_profile_key(profile)
                || profile_choices(selected).is_err()
                || unique(current.providers.keys().map(String::as_str), provider).is_err()
            {
                return None;
            }
            let snapshots = [before, &current];
            if !snapshots.iter().all(|auth| {
                self.public(auth, provider)
                    && self.public_profile(auth, store, provider, profile)
                    && variable.is_none_or(|name| self.public_variable(auth, name))
            }) {
                return None;
            }
            let mut text = format!(
                "Selected {} for {}.",
                super::display::label(profile),
                super::display::label(provider)
            );
            if let Some(name) = variable {
                text.push_str(&format!(
                    "\nEnvironment variable {name} still takes precedence."
                ));
            }
            // A stored value can span the join between otherwise safe names.
            snapshots
                .iter()
                .all(|auth| !self.private(auth, &text))
                .then_some(text)
        });
        detail.unwrap_or_else(|| {
            if variable.is_some() {
                "Selected a saved profile.\nAn environment key still takes precedence.".into()
            } else {
                "Selected a saved profile.".into()
            }
        })
    }

    pub(super) fn label<'b>(&self, auth: &AuthFile, text: &'b str) -> Cow<'b, str> {
        if self.public(auth, text) {
            super::display::label(text)
        } else {
            Cow::Borrowed("(private)")
        }
    }

    pub(super) fn path_label(&self, auth: &AuthFile, store: &AuthStore) -> String {
        let path = store.path().to_string_lossy();
        if self.private(auth, &path) {
            "(private)".to_owned()
        } else {
            super::display::label(&path).into_owned()
        }
    }
}

pub(super) fn connected(args: ListArgs) -> Result<i32, CliError> {
    let paths = runtime::config_paths(&runtime::current_workspace_root()?)?;
    let catalog = catalog_for(&paths).map_err(|_| unavailable())?;
    let store = paths.auth_store();
    let auth = store.load().map_err(|_| unavailable())?;
    let environment = Environment::capture(&catalog)?;
    // The offline inventory deliberately avoids the MCP runtime. It also
    // needs former registrations so the user can review a leftover sign-in.
    let global = mcp_add::global_paths().map_err(|_| unavailable())?;
    let saved = OAuthTokenStore::for_paths(&global)
        .map_err(|_| unavailable())?
        .read_all_servers()
        .map_err(|_| unavailable())?;
    let servers = opencode_integrations::config::load_config(&global)
        .map_err(|_| unavailable())?
        .mcp_servers;
    let private = |name: &str| browse::private(name, &servers, &saved);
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
        let variable = spec.and_then(|provider| environment.source(provider));
        let mut connections = Vec::new();
        if let Some(account) = auth
            .providers
            .get(id)
            .filter(|_| !spec.is_some_and(|route| route.env_only))
        {
            for name in profile_choices(account)? {
                if !account.has_usable_profile_key(name) {
                    continue;
                }
                if !environment.public_profile(&auth, &store, id, name) || private(name) {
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
            if !environment.public_variable(&auth, name) || private(name) {
                return Err(unavailable());
            }
            connections.push(Connection::Env { name, active: true });
        }
        if connections.is_empty() {
            continue;
        }
        if !environment.public(&auth, id) || private(id) {
            return Err(unavailable());
        }
        providers.push(ConnectedProvider {
            id: Cow::Borrowed(id),
            name: id,
            available,
            connections,
        });
    }
    // Namespace server IDs so an API provider and a server named, for
    // example, "openai" are independent. Never guess on a literal collision.
    for (name, account) in &saved {
        let id = format!("mcp:{name}");
        if !browse::public_name(name)
            || !environment.public(&auth, name)
            || !environment.public(&auth, &id)
            || private(&id)
            || listed.contains(id.as_str())
        {
            return Err(unavailable());
        }
        let registration = servers
            .get(name)
            .filter(|server| mcp_auth::selectable(server));
        let active = registration.is_some_and(|server| mcp_auth::current_sign_in(server, account));
        providers.push(ConnectedProvider {
            id: Cow::Owned(id),
            name,
            available: registration.is_some(),
            connections: vec![Connection::Credential {
                id: "default",
                label: "default",
                method: "oauth",
                selected: true,
                active,
            }],
        });
    }
    if args.json {
        return super::print_json_listing(&providers);
    }
    let width = columns().unwrap_or(usize::MAX);
    if providers.is_empty() {
        return super::print_listing(|out| line(out, width, "No authenticated providers."));
    }
    let mut rows = Vec::new();
    for provider in providers {
        for connection in provider.connections {
            let (account, source, state) = match connection {
                Connection::Env { name, .. } => (name, "environment", "active"),
                Connection::Credential {
                    label,
                    method: "oauth",
                    active,
                    ..
                } => {
                    let state = if !provider.available {
                        "unavailable"
                    } else if active {
                        "saved"
                    } else {
                        "needs sign-in"
                    };
                    (label, "oauth", state)
                }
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
                provider.id.to_string(),
                account.to_owned(),
                source.to_owned(),
                state.to_owned(),
            ]);
        }
    }
    let headers = [
        if saved.is_empty() {
            "PROVIDER"
        } else {
            "INTEGRATION"
        },
        "ACCOUNT",
        "SOURCE",
        "STATUS",
    ];
    super::print_listing(|out| accounts(out, width, &headers, &rows))
}

fn accounts(
    out: &mut impl Write,
    width: usize,
    headers: &[&str],
    rows: &[Vec<String>],
) -> io::Result<()> {
    let table = super::render_table(headers, rows);
    if width == usize::MAX || table.lines().all(|row| cells(row) <= width) {
        return write!(out, "{table}");
    }
    let indent = if width >= 20 { "  " } else { "" };
    for (i, row) in rows.iter().enumerate() {
        if i != 0 {
            writeln!(out)?;
        }
        // The first two columns contain opaque names. Keep literal middle
        // dots in them and only break between metrics in the status fields.
        let mut fields = headers
            .iter()
            .zip(row)
            .map(|(heading, value)| format!("{heading} {}", super::display::label(value)));
        for (field, padding) in fields.by_ref().take(2).zip(["", indent]) {
            wrap(out, width, padding, &field)?;
        }
        let status = fields.collect::<Vec<_>>().join(" · ");
        line(out, width, &format!("{indent}{status}"))?;
    }
    Ok(())
}

fn env_present(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| !zeroize::Zeroizing::new(value).trim().is_empty())
}

/// `opencode-rs auth list [--json]`.
pub async fn list_command(args: ListArgs) -> Result<i32, CliError> {
    let workspace_root = runtime::current_workspace_root()?;
    let paths = runtime::config_paths(&workspace_root)?;
    let catalog = catalog_for(&paths).map_err(|_| unavailable())?;
    let store = paths.auth_store();
    let auth = store.load().map_err(|_| unavailable())?;
    let environment = Environment::capture(&catalog)?;
    let profiles = |id: &str| -> Result<Vec<String>, CliError> {
        if !environment.public(&auth, id) {
            return Err(unavailable());
        }
        let Some(entry) = auth.providers.get(id) else {
            return Ok(Vec::new());
        };
        let names = profile_choices(entry).map_err(|_| unavailable())?;
        if !names
            .iter()
            .all(|name| environment.public_profile(&auth, &store, id, name))
        {
            return Err(unavailable());
        }
        Ok(names.into_iter().map(str::to_owned).collect())
    };
    let mut providers: Vec<AuthProviderRow> = Vec::new();
    let mut listed: BTreeSet<String> = BTreeSet::new();
    for spec in &catalog.providers {
        if !variables(spec).all(|name| environment.public_variable(&auth, name)) {
            return Err(unavailable());
        }
        listed.insert(spec.id.clone());
        let aliases: Vec<String> = provider_auth_env_aliases(spec)
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let env_set = environment.source(spec).is_some();
        let account = auth.providers.get(&spec.id);
        let stored = account.is_some_and(|entry| entry.has_profile_key(entry.active_profile()));
        let usable = env_set
            || (!spec.env_only
                && account
                    .is_some_and(|entry| entry.has_usable_profile_key(entry.active_profile())));
        let source = if env_set {
            Some("env")
        } else if stored && !spec.env_only {
            Some("auth.toml")
        } else {
            None
        };
        providers.push(AuthProviderRow {
            provider: spec.id.clone(),
            profiles: profiles(&spec.id)?,
            env_var: Some(spec.api_key_env.clone()),
            env_aliases: aliases,
            stored,
            env_set,
            env_only: spec.env_only,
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
        let stored = entry.has_profile_key(entry.active_profile());
        providers.push(AuthProviderRow {
            provider: provider.clone(),
            profiles: profiles(provider)?,
            env_var: None,
            env_aliases: Vec::new(),
            stored,
            env_set: false,
            env_only: false,
            usable: entry.has_usable_profile_key(entry.active_profile()),
            source: stored.then(|| "auth.toml".to_owned()),
        });
    }
    let auth_path = paths.auth_file.display().to_string();
    if environment.private(&auth, &auth_path) {
        return Err(unavailable());
    }
    let payload = AuthListPayload {
        auth_path,
        providers,
    };
    if args.json {
        return super::print_json_listing(&payload);
    }
    let width = columns().unwrap_or(usize::MAX);
    super::print_listing(|out| write_auth_table(out, width, &payload))
}

fn write_auth_table(
    out: &mut impl Write,
    width: usize,
    payload: &AuthListPayload,
) -> io::Result<()> {
    let auth_path = super::display::label(&payload.auth_path);
    if payload.providers.is_empty() {
        line(out, width, "No providers found in the model catalog.")?;
        return wrap(out, width, "", &format!("Auth file: {auth_path}"));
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
            if row.env_only {
                env_label.push_str(" (env only)");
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
    accounts(out, width, &headers, &rows)?;
    for row in &payload.providers {
        if row.profiles.is_empty() {
            continue;
        }
        let labels = row
            .profiles
            .iter()
            .map(|name| super::display::label(name))
            .collect::<Vec<_>>();
        writeln!(out)?;
        wrap(
            out,
            width,
            "",
            &format!(
                "{} saved profiles ({})  {}",
                super::display::label(&row.provider),
                if row.env_only {
                    "unused, environment only"
                } else {
                    "selected first"
                },
                labels.join(", ")
            ),
        )?;
    }
    writeln!(out)?;
    wrap(out, width, "", &format!("Auth file: {auth_path}"))?;
    const GUIDE: &str = "Key values are never printed. Store one with `opencode-rs auth set <provider>`; remove a stored key with `opencode-rs auth remove <provider>` (environment variables are untouched).";
    if cells(GUIDE) <= width {
        return writeln!(out, "{GUIDE}");
    }
    line(out, width, "Key values are never printed.")?;
    line(out, width, "Store or remove a saved key with")?;
    line(out, width, "  opencode-rs auth set <provider>")?;
    line(out, width, "  opencode-rs auth remove <provider>")?;
    line(out, width, "Environment variables are untouched.")
}

pub(super) fn interactive() -> bool {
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

#[derive(Clone, Copy)]
pub(super) enum Target<'a> {
    Login,
    Saved,
    Switch(&'a AuthStore),
    RemoveAll,
}

fn no_usable_profiles() -> CliError {
    CliError::Message("No usable saved profiles. Run auth login to save a valid API key.".into())
}

// A private but valid name can still be supplied explicitly. Never suggest
// that workaround for a name or key the writer would reject.
fn usable_switch_target(
    entry: &AuthProvider,
    store: &AuthStore,
    provider: &str,
    name: &str,
) -> bool {
    entry.has_usable_profile_key(name) && store.validate_profile(provider, name).is_ok()
}

// Keep the full snapshot and its ordinals for exact resolution. Only show
// providers that can lead to a public, usable row in the second picker.
fn filter_switch_providers(
    choices: &mut [Choice<'_>],
    auth: &AuthFile,
    store: &AuthStore,
    environment: &Environment<'_>,
    catalog: &ModelCatalog,
) -> Result<(), CliError> {
    if choices.len() > super::auth_picker::MAX_CHOICES {
        return Ok(()); // The picker rejects the entire oversized list.
    }
    // unique() must not resolve an ID with a padded twin.
    let padded: BTreeSet<_> = auth
        .providers
        .keys()
        .filter(|id| id.trim() != id.as_str())
        .map(|id| id.trim())
        .collect();
    let env_only: BTreeSet<_> = catalog
        .providers
        .iter()
        .filter(|spec| spec.env_only)
        .map(|spec| spec.id.as_str())
        .collect();
    let mut any_usable = false;
    for choice in choices {
        let provider = choice.name;
        if env_only.contains(provider) {
            choice.private = true;
            continue;
        }
        if provider != provider.trim() || padded.contains(provider) {
            choice.private = true;
            continue;
        }
        let entry = auth.providers.get(provider).ok_or_else(unavailable)?;
        let Ok(names) = profile_choices(entry) else {
            choice.private = true;
            continue;
        };
        choice.private |= names.len() > super::auth_picker::MAX_CHOICES;
        let mut usable = names
            .into_iter()
            .filter(|name| usable_switch_target(entry, store, provider, name))
            .peekable();
        any_usable |= usable.peek().is_some();
        choice.private = choice.private
            || !usable.any(|name| environment.public_profile(auth, store, provider, name));
    }
    if !any_usable {
        if !auth.providers.is_empty()
            && auth
                .providers
                .keys()
                .all(|id| env_only.contains(id.as_str()))
        {
            return Err(CliError::Message("Saved profiles are unused for environment-only providers. Set their key variables or use auth remove for cleanup.".into()));
        }
        return Err(no_usable_profiles());
    }
    Ok(())
}

pub(super) fn provider_id(
    requested: Option<&str>,
    auth: &AuthFile,
    catalog: Option<&ModelCatalog>,
    target: Target<'_>,
    preview: Option<&Environment<'_>>,
) -> Result<String, CliError> {
    let configured = || {
        catalog
            .into_iter()
            .flat_map(|c| c.providers.iter().map(|p| p.id.as_str()))
    };
    let saved = || auth.providers.keys().map(String::as_str);
    let mut names: Vec<_> = match target {
        Target::Login => configured().collect(),
        Target::Saved | Target::Switch(_) | Target::RemoveAll => saved().collect(),
    };
    names.sort_unstable();
    let name = if let Some(requested) = requested {
        requested.trim()
    } else {
        if names.is_empty() && !matches!(target, Target::Switch(_)) {
            return Err(CliError::Message("No eligible providers found.".into()));
        }
        let login = matches!(target, Target::Login);
        let mut choices: Vec<_> = names
            .iter()
            .map(|name| {
                let saved = login
                    && auth.providers.get(*name).is_some_and(|account| {
                        account
                            .profile_names()
                            .iter()
                            .any(|profile| account.has_profile_key(profile))
                    });
                let active = login
                    && preview
                        .zip(catalog)
                        .is_some_and(|(environment, catalog)| environment.active(catalog, name));
                Choice {
                    name,
                    hint: provider_hint(
                        saved,
                        active,
                        login
                            && catalog
                                .and_then(|c| c.provider(name))
                                .is_some_and(|spec| spec.env_only),
                    ),
                    private: preview.is_none_or(|environment| !environment.public(auth, name)),
                }
            })
            .collect();
        if let Target::Switch(store) = target {
            filter_switch_providers(
                &mut choices,
                auth,
                store,
                preview.ok_or_else(unavailable)?,
                catalog.ok_or_else(unavailable)?,
            )?;
        }
        let labels = Labels {
            title: if login {
                "Choose a provider"
            } else {
                "Provider with saved keys"
            },
            prompt: "Provider number or ID",
            empty: "No providers found",
            invalid_number: "Choose a provider from the list.",
        };
        let field = if login {
            AccountField::Provider
        } else {
            AccountField::SavedProvider
        };
        let selected = choose_account(field, labels, &choices)?
            .ok_or_else(|| CliError::Message("Cancelled.".into()))?;
        names[selected]
    };
    if name.is_empty() {
        return Err(CliError::Message("provider id must not be empty".into()));
    }
    let resolved = unique(names.iter().copied(), name)?.unwrap_or(name);
    if matches!(target, Target::RemoveAll) {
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
    target: Target<'_>,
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
        if provider_id(requested, &current, Some(catalog), target, None)? != selected {
            return Err(CliError::Message(
                "The saved provider profile changed. Review it again.".into(),
            ));
        }
    }
    Ok(())
}

enum ProfileAction {
    Switch,
    SignOut,
    Replace,
}

fn pick_profile<'a>(
    names: &[&'a str],
    auth: &AuthFile,
    store: &AuthStore,
    provider: &str,
    environment: &Environment<'_>,
    action: ProfileAction,
    overridden: bool,
) -> Result<&'a str, CliError> {
    let entry = auth.providers.get(provider).ok_or_else(unavailable)?;
    let eligible = |name: &str| match action {
        ProfileAction::Switch => usable_switch_target(entry, store, provider, name),
        ProfileAction::SignOut | ProfileAction::Replace => entry.has_profile_key(name),
    };
    if matches!(action, ProfileAction::Switch) && !names.iter().any(|name| eligible(name)) {
        return Err(no_usable_profiles());
    }
    let choices: Vec<_> = names
        .iter()
        .map(|name| Choice {
            name,
            hint: if *name == entry.active_profile() {
                " (selected)"
            } else {
                ""
            },
            private: !eligible(name) || !environment.public_profile(auth, store, provider, name),
        })
        .collect();
    let labels = Labels {
        title: match action {
            ProfileAction::Switch => "Switch Profile",
            ProfileAction::SignOut => "Sign Out",
            ProfileAction::Replace => "Replace Key",
        },
        prompt: "Choose a profile number",
        empty: "No profiles found",
        invalid_number: "No profile selected.",
    };
    // Show only the resolved ID from this snapshot, never a typed alias.
    // Apply the same portable alphabet and privacy checks as a profile row.
    let caption = (environment.public_profile(auth, store, provider, provider)
        && provider
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && !provider.ends_with('.')
        && !provider.contains("..")
        && auth
            .providers
            .keys()
            .all(|other| other == provider || !other.trim().eq_ignore_ascii_case(provider)))
    .then(|| format!("Provider {provider}"))
    .filter(|label| environment.public(auth, label));
    let field = AccountField::Profile {
        caption: caption.as_deref(),
        overridden,
    };
    let selected = choose_account(field, labels, &choices)?
        .ok_or_else(|| CliError::Message("Cancelled.".into()))?;
    Ok(names[selected])
}

fn named_profile<'a>(names: &[&'a str], name: &str) -> Result<&'a str, CliError> {
    unique(names.iter().copied(), name)?
        .ok_or_else(|| CliError::Message("No such saved profile. See auth list.".into()))
}

fn confirm_logout(provider: &str, name: &str, overridden: bool) -> Result<(), CliError> {
    let notice = if overridden {
        "The environment key will remain in use.\r\n"
    } else {
        ""
    };
    if !super::confirm::ask(&format!(
        "{notice}Remove saved profile {} for {}?",
        super::display::label(name),
        super::display::label(provider)
    ))? {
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
    let environment = Environment::capture(&catalog)?;
    let requested = provider.as_deref();
    let target = Target::Switch(&store);
    let provider = provider_id(requested, &auth, Some(&catalog), target, Some(&environment))?;
    let provider = provider.as_str();
    if catalog
        .providers
        .iter()
        .any(|spec| spec.env_only && spec.id == provider)
    {
        return Err(CliError::Message(ENV_ONLY.into()));
    }
    let entry = auth
        .providers
        .get(provider)
        .ok_or_else(|| CliError::Message("No saved profiles for that provider.".into()))?;
    let revision = entry.revision();
    let names = profile_choices(entry)?;
    let profile = match name.as_deref() {
        Some(profile) => named_profile(&names, profile)?,
        None => pick_profile(
            &names,
            &auth,
            &store,
            provider,
            &environment,
            ProfileAction::Switch,
            environment.active(&catalog, provider),
        )?,
    };
    reviewed_catalog(&paths, &catalog, requested, provider, target)?;
    store
        .switch_profile_if_current(provider, profile, &revision)
        .map_err(profile_error)?;
    let variable = catalog
        .provider(provider)
        .and_then(|spec| environment.source(spec));
    let receipt = environment.switch_receipt(&auth, &store, provider, profile, variable);
    super::write_mutation_receipt(
        io::stdout().lock(),
        receipt,
        "The profile is selected but printing failed. Check auth list before retrying.",
    )
}

pub(super) async fn logout_command(
    provider: Option<String>,
    profile: Option<&str>,
) -> Result<i32, CliError> {
    remove(provider, Removal::Profile(profile)).await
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
    remove(Some(provider.to_owned()), Removal::All).await
}

enum Removal<'a> {
    Profile(Option<&'a str>),
    All,
}

async fn remove(provider: Option<String>, removal: Removal<'_>) -> Result<i32, CliError> {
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
        Removal::Profile(Some(_)) if !pick_provider => catalog_for(&paths).ok(),
        _ => Some(catalog_for(&paths)?),
    };
    let store = paths.auth_store();
    let auth = store.load()?;
    let environment = catalog
        .as_ref()
        .map(Environment::capture)
        .transpose()?
        .unwrap_or_default();
    let target = if matches!(removal, Removal::All) {
        Target::RemoveAll
    } else {
        Target::Saved
    };
    // Only an entirely interactive, unnamed logout may select a different
    // kind of account. Keep the provider snapshot and its existing review.
    let provider = if pick_provider && matches!(removal, Removal::Profile(None)) {
        match Box::pin(logout::pick(&auth, &environment)).await? {
            browse::Pick::ProvidersOnly => None,
            browse::Pick::Provider(id) => Some(id),
            browse::Pick::Finished(code) => return Ok(code),
        }
    } else {
        provider
    };
    let requested = provider.as_deref();
    let provider = provider_id(
        requested,
        &auth,
        catalog.as_ref(),
        target,
        Some(&environment),
    )?;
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
                available
                    .into_iter()
                    .map(|name| environment.label(&auth, name))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let provider = environment.label(&auth, provider);
            return Err(CliError::Message(format!(
                "unknown provider `{provider}`: not present in the model catalog and no stored key was found (available: {available})"
            )));
        }
        let mut message = format!(
            "no stored API key for provider `{}` in {}; nothing to remove",
            environment.label(&auth, provider),
            environment.path_label(&auth, &store)
        );
        if let Some(env_name) = environment.source_label(&auth, catalog, provider) {
            message.push_str(&format!(
                " (the environment variable {env_name} is set and is not managed by auth.toml)"
            ));
        }
        return Err(CliError::Message(message));
    };
    let revision = entry.revision();
    let (mut receipt, failed) = match removal {
        Removal::Profile(name) => {
            let names = profile_choices(entry)?;
            let overridden = catalog
                .as_ref()
                .is_some_and(|catalog| environment.active(catalog, provider));
            let profile = match name {
                Some(name) => named_profile(&names, name)?,
                None if names.len() == 1 => entry.active_profile(),
                None if interactive() => pick_profile(
                    &names,
                    &auth,
                    &store,
                    provider,
                    &environment,
                    ProfileAction::SignOut,
                    overridden,
                )?,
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
                if !environment.public(&auth, provider)
                    || !environment.public_profile(&auth, &store, provider, profile)
                    || !entry.has_profile_key(profile)
                {
                    return Err(unavailable());
                }
                confirm_logout(provider, profile, overridden)?;
            }
            if let Some(catalog) = &catalog {
                reviewed_catalog(&paths, catalog, requested, provider, target)?;
            }
            store.remove_profile_if_current(provider, profile, &revision)?;
            (
                if catalog.is_some() {
                    format!(
                        "Removed saved profile {} for {}.",
                        environment.label(&auth, profile),
                        environment.label(&auth, provider)
                    )
                } else {
                    // An explicit sign-out can repair local accounts even
                    // when a broken catalog prevents checking key aliases.
                    "Removed saved profile.".to_owned()
                },
                "The saved profile was removed but printing failed. Check auth list before retrying.",
            )
        }
        Removal::All => {
            store.remove_api_key_if_current(provider, &revision)?;
            (
                format!(
                    "Removed stored API key for provider `{}` from {}.",
                    environment.label(&auth, provider),
                    environment.path_label(&auth, &store)
                ),
                "The saved provider keys were removed but printing failed. Check auth list before retrying.",
            )
        }
    };
    if let Some(env_name) = catalog
        .as_ref()
        .and_then(|catalog| environment.source_label(&auth, catalog, provider))
    {
        receipt.push_str(&format!(
            "\nEnvironment variable {env_name} is still set and was not changed."
        ));
    }
    super::write_mutation_receipt(io::stdout().lock(), receipt, failed)
}
