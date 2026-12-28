//! An explicit, local-only nickname for one current MCP sign-in.

use std::collections::BTreeMap;
use std::io::{self, Write};

use super::{auth, mcp_add, mcp_auth, CliError};
use opencode_integrations::config::{load_config, ConfigPaths, McpServerConfig};
use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth};

#[derive(Clone, PartialEq, Eq, clap::Args)]
pub struct McpLabelArgs {
    /// Exact name of the globally configured MCP server.
    server: String,
    /// Local, non-secret nickname (up to 64 bytes of letters, numbers, spaces, dots, dashes or underscores).
    #[arg(
        long,
        value_name = "NAME",
        conflicts_with = "clear",
        allow_hyphen_values = true
    )]
    set: Option<String>,
    /// Remove the local nickname without signing out.
    #[arg(long)]
    clear: bool,
}

impl std::fmt::Debug for McpLabelArgs {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fmt.debug_struct("McpLabelArgs").finish_non_exhaustive()
    }
}

fn unavailable() -> CliError {
    CliError::Message(
        "Cannot verify this label. Check the global MCP registration and current sign-in.".into(),
    )
}

fn invalid() -> CliError {
    CliError::Message("Use a short, plain local label without credential material.".into())
}

pub(super) const PRIVATE: &str = "(private)";

pub(super) fn with_provider_keys<T>(
    paths: &ConfigPaths,
    review: impl FnOnce(&dyn Fn(&str) -> bool, &dyn Fn(&str) -> bool) -> T,
) -> Result<T, CliError> {
    // Keep both the ordinary catalog and an explicit override in the
    // display guard. Never resolve relative files against the project.
    let mut catalog = crate::runtime::offline_catalog(paths).ok_or_else(unavailable)?;
    if let Some(value) = std::env::var_os(crate::runtime::MODELS_ENV_VAR).filter(|v| !v.is_empty())
    {
        let path = std::path::PathBuf::from(value);
        if !path.is_absolute() {
            return Err(unavailable());
        }
        let additional = crate::runtime::offline_catalog(&paths.clone().with_model_catalog(path))
            .ok_or_else(unavailable)?;
        catalog.providers.extend(additional.providers);
    }
    let keys = paths.auth_store().load().map_err(|_| unavailable())?;
    let env = auth::Environment::capture(&catalog).map_err(|_| unavailable())?;
    Ok(review(&|text| env.private(&keys, text), &|text| {
        env.label(&keys, text) == text
    }))
}

/// Check names and receipt paths against one snapshot for this operation.
/// Avoid retaining account data in a chooser or across a browser round trip.
pub(super) fn with_visibility<T>(
    paths: &ConfigPaths,
    servers: &BTreeMap<String, McpServerConfig>,
    saved: &BTreeMap<String, StoredServerAuth>,
    review: impl FnOnce(&dyn Fn(&str) -> bool) -> T,
) -> Result<T, CliError> {
    with_provider_keys(paths, |_, printable| {
        review(&|value| {
            value != PRIVATE && printable(value) && !auth::browse::private(value, servers, saved)
        })
    })
}

/// Never let display-only failures block a local sign-out. The original
/// name remains the identity used for every store lookup and mutation.
pub(super) fn receipt<'a, const N: usize>(
    paths: &ConfigPaths,
    store: &OAuthTokenStore,
    values: [&'a str; N],
) -> [&'a str; N] {
    let checked = || {
        let servers = load_config(paths).ok()?.mcp_servers;
        let saved = store.read_all_servers().ok()?;
        with_visibility(paths, &servers, &saved, |public| {
            values.map(|value| if public(value) { value } else { PRIVATE })
        })
        .ok()
    };
    checked().unwrap_or([PRIVATE; N])
}

pub(super) fn command(args: McpLabelArgs) -> Result<i32, CliError> {
    let paths = mcp_add::global_paths().map_err(|_| unavailable())?;
    let store = OAuthTokenStore::for_paths(&paths).map_err(|_| unavailable())?;
    let settings = load_config(&paths).map_err(|_| unavailable())?;
    let server = settings
        .mcp_servers
        .get(&args.server)
        .filter(|s| mcp_auth::selectable(s))
        .ok_or_else(unavailable)?;
    let saved = store.read_all_servers().map_err(|_| unavailable())?;
    let account = saved
        .get(&args.server)
        .filter(|auth| mcp_auth::current_sign_in(server, auth))
        .ok_or_else(unavailable)?;
    let previous = store
        .server_label(&args.server, account)
        .map_err(|_| unavailable())?;

    // Check other profiles too, including hidden alternatives and former
    // MCP registrations. Clearing never prints or accepts label text.
    let show = args.set.is_none() && !args.clear;
    let candidate = if show {
        previous.as_deref()
    } else {
        args.set.as_deref()
    };
    if let Some(name) = candidate {
        if name.len() > 64
            || name.starts_with('-')
            || !with_visibility(&paths, &settings.mcp_servers, &saved, |public| public(name))?
        {
            return Err(invalid());
        }
    }
    if !load_config(&paths).is_ok_and(|now| now.mcp_servers == settings.mcp_servers) {
        return Err(unavailable());
    }
    if show {
        // Recheck after the display guards. Do not publish a stale label.
        if store
            .server_label(&args.server, account)
            .map_err(|_| unavailable())?
            != previous
        {
            return Err(unavailable());
        }
        return super::print_listing(|out| {
            writeln!(
                out,
                "{}",
                previous.as_deref().unwrap_or("No local label set.")
            )
        });
    }
    store
        .write_server_label_if_current(
            &args.server,
            account,
            previous.as_deref(),
            args.set.as_deref(),
        )
        .map_err(|_| unavailable())?;
    let receipt = if args.clear {
        "Local MCP label cleared."
    } else {
        "Local MCP label saved."
    };
    super::write_mutation_receipt(
        io::stdout().lock(),
        receipt,
        "The local MCP label changed but printing failed.",
    )
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    #[test]
    fn mcp_label_debug_never_includes_server_or_nickname() {
        let args = crate::cli::Cli::try_parse_from([
            "opencode-rs",
            "mcp",
            "label",
            "PrivateIdentity",
            "--set",
            "PrivateNickname",
        ])
        .unwrap();
        let debug = format!("{args:?}");
        assert!(!debug.contains("PrivateIdentity"));
        assert!(!debug.contains("PrivateNickname"));
    }
}
