//! Combine provider accounts and current MCP sign-ins only for bare,
//! interactive logout. A displayed label never becomes an account key.

use super::{
    browse::{self, Entry, Pick, Route},
    unavailable, AuthFile, CliError, Environment,
};
use crate::cli::{auth_picker::MAX_CHOICES, mcp_add, mcp_auth, mcp_label};
use opencode_integrations::config::load_config;
use opencode_integrations::mcp::OAuthTokenStore;

pub(super) async fn pick(auth: &AuthFile, environment: &Environment<'_>) -> Result<Pick, CliError> {
    let paths = mcp_add::global_paths()?;
    let store = OAuthTokenStore::for_paths(&paths).map_err(|_| unavailable())?;
    let mut saved = store.read_all_servers().map_err(|_| unavailable())?;
    if saved.is_empty() {
        return Ok(Pick::ProvidersOnly);
    }
    let servers = load_config(&paths).map_err(|_| unavailable())?.mcp_servers;
    let eligible: Vec<_> = servers
        .values()
        .filter(|server| {
            mcp_auth::selectable(server)
                && saved
                    .get(&server.name)
                    .is_some_and(|account| mcp_auth::current_sign_in(server, account))
        })
        .collect();
    if eligible.is_empty() {
        return Ok(Pick::ProvidersOnly);
    }
    if auth.providers.len().saturating_add(eligible.len()) > MAX_CHOICES {
        return Err(CliError::Message(
            "Too many integrations. Supply an exact provider or MCP server name.".into(),
        ));
    }

    let entries = mcp_label::with_visibility(&paths, &servers, &saved, |public| {
        let visible = |name: &str| {
            browse::public_name(name) && environment.public(auth, name) && public(name)
        };
        let mut entries = Vec::new();
        for (id, account) in &auth.providers {
            let profiles = account.profile_names();
            if visible(id)
                && profiles.iter().any(|name| account.has_profile_key(name))
                && profiles.iter().all(|name| public(name))
            {
                entries.push(Entry {
                    route: Route::Provider(id),
                    label: format!("Provider: {id}"),
                    hint: "",
                });
            }
        }
        for server in eligible {
            if visible(&server.name) {
                entries.push(Entry {
                    route: Route::Server(server),
                    label: format!("MCP OAuth: {}", server.name),
                    hint: "",
                });
            }
        }
        entries
    })
    .map_err(|_| unavailable())?;
    match browse::choose(&entries, "Select integration to sign out")? {
        Route::Provider(id) => Ok(Pick::Provider(id.to_owned())),
        // Only account rows are ever offered for removal.
        Route::Form(..) => Err(unavailable()),
        Route::Server(server) => {
            let account = saved.remove(&server.name).ok_or_else(unavailable)?;
            drop(saved);
            mcp_auth::logout_from_picker(&paths, &store, server, &account)
                .await
                .map(Pick::Finished)
        }
    }
}
