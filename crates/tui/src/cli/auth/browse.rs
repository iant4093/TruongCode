//! Combined, local sign-in chooser. This only enumerates trusted global
//! registrations and the model catalog. It does not start a service.

use super::{AuthFile, Choice, CliError, Environment, Labels, ModelCatalog};
use crate::cli::{
    auth_picker::{choose_account, AccountField, MAX_CHOICES},
    mcp_add, mcp_auth,
};
use opencode_core::ProviderSpec;
use opencode_integrations::config::{load_config, McpLogin, McpServerConfig};
use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth};
use std::collections::BTreeMap;

pub(in crate::cli) enum Pick {
    ProvidersOnly,
    Provider(String),
    Finished(i32),
}

// A Go key can be managed if already saved. An ordinary custom gateway
// remains a service in its own right, regardless of its name.
const POPULAR: &[&str] = &[
    "opencode-go",
    "opencode",
    "google-ai-plan",
    "openai",
    "anthropic",
    "claude-agent",
    "github-copilot",
    "google",
];

#[derive(Clone, Copy)]
pub(super) enum Route<'a> {
    Provider(&'a str),
    Server(&'a McpServerConfig),
    Form(&'a str, &'a McpLogin),
}

pub(super) struct Entry<'a> {
    pub(super) route: Route<'a>,
    pub(super) label: String,
    pub(super) hint: &'static str,
}

/// Never echo settings that may contain credentials. Authorization scheme
/// names are case-insensitive, and their separator may include extra spaces.
fn private_setting(name: &str, server: &McpServerConfig) -> bool {
    let matches = |value: &str| !value.trim().is_empty() && name.contains(value.trim());
    server.headers.iter().any(|(key, value)| {
        matches(value)
            || ((key.eq_ignore_ascii_case("authorization")
                || key.eq_ignore_ascii_case("proxy-authorization"))
                && value
                    .trim()
                    .split_once(char::is_whitespace)
                    .is_some_and(|(_, secret)| matches(secret)))
    }) || server.env.values().any(|value| matches(value))
        || server
            .oauth_config()
            .and_then(|oauth| oauth.client_secret.as_deref())
            .is_some_and(matches)
}

/// Check across services too. In particular, the name of one provider's
/// profile might contain the saved token of a removed MCP registration.
pub(in crate::cli) fn private(
    name: &str,
    servers: &BTreeMap<String, McpServerConfig>,
    saved: &BTreeMap<String, StoredServerAuth>,
) -> bool {
    mcp_auth::contains_credential(saved, name)
        || servers.values().any(|server| private_setting(name, server))
}

pub(super) fn public_name(name: &str) -> bool {
    !name.contains(['@', '?', '=', '/', '\\', ':'])
}

// Only group a Go alias with its hosted parent. A local gateway can
// reuse either ID without losing its own API-key setup path.
fn hosted(spec: &ProviderSpec) -> bool {
    spec.api.is_none()
        && reqwest::Url::parse(&spec.base_url).is_ok_and(|url| {
            url.scheme() == "https"
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url
                    .host_str()
                    .is_some_and(|host| host == "opencode.ai" || host.ends_with(".opencode.ai"))
                && url.path().starts_with("/inference/")
        })
}

pub(in crate::cli) async fn pick(
    catalog: &ModelCatalog,
    auth: &AuthFile,
    preview: &Environment<'_>,
    explicit: bool,
    no_browser: bool,
    named: Option<&str>,
) -> Result<Pick, CliError> {
    let paths = mcp_add::global_paths()?;
    let settings = load_config(&paths).map_err(|_| {
        CliError::Message(
            "Could not read global MCP settings. Check config.toml or use --method api.".into(),
        )
    })?;
    let servers = &settings.mcp_servers;
    let mut providers = BTreeMap::new();
    for spec in &catalog.providers {
        providers
            .entry(spec.id.as_str())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(spec));
    }
    let eligible: Vec<_> = servers
        .values()
        .filter(|server| mcp_auth::selectable(server))
        .collect();
    let hosted_id = |id: &str| providers.get(id).copied().flatten().is_some_and(hosted);
    let paired_go = hosted_id("opencode") && hosted_id("opencode-go");
    if named.is_none() && !explicit && eligible.is_empty() && !paired_go {
        return Ok(Pick::ProvidersOnly);
    }
    let forms = if eligible.is_empty() {
        BTreeMap::new()
    } else {
        // Invalid forms should not hide an independent API key or MCP server.
        let forms = McpLogin::choices(&paths).unwrap_or_default();
        if forms
            .values()
            .next()
            .is_some_and(|form| form.servers() != servers)
        {
            return Err(super::unavailable());
        }
        forms
    };
    if let Some(name) = named {
        // Check the whole registration list before privacy filtering, so
        // a hidden or disabled homonym cannot select a different service.
        let mut matches = servers
            .keys()
            .chain(forms.keys())
            .filter(|id| id.trim().eq_ignore_ascii_case(name));
        let Some(first) = matches.next() else {
            return Ok(Pick::ProvidersOnly);
        };
        if first != name || matches.next().is_some() {
            return Err(super::unavailable());
        }
    }
    if eligible
        .len()
        .saturating_add(providers.len())
        .saturating_add(forms.len())
        > MAX_CHOICES
    {
        return Err(CliError::Message(
            "Too many integrations. Supply an exact provider or MCP server name.".into(),
        ));
    }
    let store = OAuthTokenStore::for_paths(&paths)?;
    let mut previous = store.read_all_servers().map_err(|_| super::unavailable())?;
    let visible = |name: &str| {
        public_name(name) && preview.public(auth, name) && !private(name, servers, &previous)
    };
    // Put the group inside the searchable label. A server and a provider
    // can have the same name. Neither can silently win an exact search.
    let mut entries: Vec<_> = eligible
        .iter()
        .filter(|s| visible(&s.name))
        .map(|&server| Entry {
            route: Route::Server(server),
            label: format!("MCP: {}", server.name),
            hint: mcp_auth::sign_in_hint(server, previous.get(&server.name)),
        })
        .collect();
    entries.extend(
        forms
            .iter()
            .filter(|(name, _)| visible(name))
            .map(|(name, group)| Entry {
                route: Route::Form(name, group),
                label: format!("MCP form: {name}"),
                hint: "choose a connection",
            }),
    );
    let mut services = Vec::new();
    for (id, spec) in providers {
        let Some(spec) = spec else { continue };
        if !visible(id) {
            continue;
        }
        let saved = auth.providers.get(id).is_some_and(|entry| {
            entry
                .profile_names()
                .iter()
                .any(|name| entry.has_profile_key(name))
        });
        if id == "opencode-go" && paired_go && !saved {
            continue;
        }
        let priority = if id == "opencode-go" && !paired_go {
            None
        } else {
            POPULAR.iter().position(|candidate| *candidate == id)
        };
        let group = if priority.is_some() {
            "Popular"
        } else {
            "Services"
        };
        let hint = super::provider_hint(saved, preview.source(spec).is_some(), spec.env_only);
        services.push((
            priority.unwrap_or(usize::MAX),
            Entry {
                route: Route::Provider(id),
                label: format!("{group}: {id}"),
                hint,
            },
        ));
    }
    services.sort_by_key(|(rank, _)| *rank);
    entries.extend(services.into_iter().map(|(_, entry)| entry));
    let route = if let Some(name) = named {
        entries
            .iter()
            .find_map(|entry| match entry.route {
                Route::Server(server) if server.name == name => Some(entry.route),
                Route::Form(id, _) if id == name => Some(entry.route),
                _ => None,
            })
            .ok_or_else(super::unavailable)?
    } else {
        choose(&entries, "Connect an integration")?
    };
    match route {
        Route::Provider(id) => Ok(Pick::Provider(id.to_owned())),
        Route::Form(name, group) => {
            super::mcp_login::from_picker(name, group, previous, no_browser)
                .await
                .map(Pick::Finished)
        }
        Route::Server(server) => {
            let original = previous.remove(&server.name);
            drop(previous);
            mcp_auth::from_picker(paths, store, server, original, no_browser)
                .await
                .map(Pick::Finished)
        }
    }
}

pub(super) fn choose<'a>(
    entries: &[Entry<'a>],
    title: &'static str,
) -> Result<Route<'a>, CliError> {
    let rows: Vec<_> = entries
        .iter()
        .map(|entry| Choice {
            name: &entry.label,
            hint: entry.hint,
            private: false,
        })
        .collect();
    let labels = Labels {
        title,
        prompt: "Integration number or name",
        empty: "No integrations found",
        invalid_number: "Choose a listed integration number.",
    };
    let index = choose_account(AccountField::Integration, labels, &rows)?
        .ok_or_else(|| CliError::Message("Cancelled.".into()))?;
    Ok(entries[index].route)
}

#[cfg(test)]
mod tests {
    use super::hosted;
    use opencode_core::model::ProviderApi;
    use opencode_integrations::config::load_model_catalog;

    #[test]
    fn provider_api_override_keeps_a_gateway_out_of_the_hosted_alias_group() {
        let catalog = load_model_catalog(None).unwrap();
        let mut provider = catalog.provider("opencode").unwrap().clone();
        assert!(hosted(&provider));
        provider.api = Some(ProviderApi::Responses("teams/infer".into()));
        assert!(!hosted(&provider));
    }
}
