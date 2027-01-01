//! `mcp auth [server]` and `mcp logout <server>`: terminal OAuth sign-in and
//! sign-out for remote MCP servers (T93).
//!
//! Sign-in reuses the T67 OAuth 2.1 machinery from
//! `opencode_integrations::mcp::oauth`: RFC 9728 / RFC 8414 (or OpenID Connect)
//! discovery, RFC 7591 dynamic client registration when no `client_id` is
//! configured, an authorization-code flow with PKCE S256 and a loopback
//! redirect, and the token exchange. Tokens are persisted to the same `0600`
//! `mcp-oauth.json` file the desktop sign-in and the MCP client use, so a later
//! `opencode-rs run` / `mcp list` connects with the stored credential.
//!
//! `--no-browser` prints the validated authorization URL to stderr and waits for
//! the callback instead of opening the system browser (useful over SSH and for
//! deterministic tests). Progress and URLs are printed; tokens, authorization
//! codes, PKCE verifiers and client secrets never are. Ctrl-C cancels the flow
//! (exit code 130) and a `--timeout` expiry fails cleanly (exit code 1); in both
//! cases the loopback listener is dropped and no tokens are stored.
//!
//! Sign-out performs the T87 best-effort RFC 7009 revocation at the stored
//! revocation endpoint and then deletes the reviewed local token entry even
//! when revocation is unavailable, rejected or times out. With
//! --require-revocation, only HTTP 200 permits local deletion. A newer sign-in
//! survives. Output never contains tokens or client secrets.

mod paste;
mod progress;

use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::sync::Arc;
use std::time::Duration;

use opencode_integrations::config::{
    load_config, ConfigError, ConfigPaths, McpLogin, McpServerConfig,
};
use opencode_integrations::mcp::oauth::{
    revoke_stored_tokens_confirmed, OAuthError, OAuthErrorKind,
};
use opencode_integrations::mcp::{
    revoke_stored_tokens, McpOAuthFlow, McpTransport, OAuthBrowserOpener, OAuthTokenStore,
    StoredServerAuth, MCP_OAUTH_FILE_NAME, REVOCATION_TIMEOUT,
};

use crate::cli::auth_picker::{choose_account, AccountField, Choice, Labels};
use crate::cli::{display, mcp_label, CliError, McpAuthArgs, McpLogoutArgs};
use crate::runtime::{EXIT_CANCELLED, EXIT_SUCCESS};

fn settings_error(error: ConfigError) -> CliError {
    match error {
        ConfigError::Parse { .. } => CliError::Message(
            "Invalid TOML or unexpected value type in the global config. Check config.toml.".into(),
        ),
        _ => CliError::Message("Could not read global MCP settings. Check config.toml.".into()),
    }
}

fn store_error(error: OAuthError) -> CliError {
    if error.kind() == OAuthErrorKind::Storage {
        CliError::Message(
            "Cannot access the local MCP account store. Check mcp-oauth.json and its permissions."
                .into(),
        )
    } else {
        error.into()
    }
}

fn token_store(paths: &ConfigPaths) -> Result<OAuthTokenStore, CliError> {
    // A relative XDG_DATA_HOME or LOCALAPPDATA would select credentials
    // from the invoking project instead of the user's global store.
    if !paths.data_dir.is_absolute() {
        return Err(CliError::Message(
            "The global data directory must be absolute.".into(),
        ));
    }
    Ok(OAuthTokenStore::new(
        paths.data_dir.join(MCP_OAUTH_FILE_NAME),
    ))
}

/// Validate that `server` can use interactive OAuth sign-in (same rules as the
/// desktop `start_mcp_oauth` path): Streamable HTTP, OAuth not opted out,
/// enabled, and a non-empty URL.
fn validate_oauth_server(name: &str, server: &McpServerConfig) -> Result<(), CliError> {
    let name = display::label(name);
    if server.transport != McpTransport::StreamableHttp {
        return Err(CliError::Message(format!(
            "MCP server `{name}` is a stdio server; OAuth sign-in only applies to Streamable HTTP servers"
        )));
    }
    if !server.oauth_enabled() {
        return Err(CliError::Message(format!(
            "OAuth is disabled for MCP server `{name}` (`oauth = false` in the global config); remove that setting or set `oauth = true` to sign in"
        )));
    }
    if !server.enabled {
        return Err(CliError::Message(format!(
            "MCP server `{name}` is disabled; enable it in the global config before signing in"
        )));
    }
    if server
        .url
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        return Err(CliError::Message(format!(
            "MCP server `{name}` has no `url` configured; OAuth needs a Streamable HTTP endpoint"
        )));
    }
    Ok(())
}

struct Selection<'a> {
    server: &'a McpServerConfig,
    previous: Option<StoredServerAuth>,
    group: Option<(&'a str, &'a McpLogin)>,
}

pub(super) fn selectable(server: &McpServerConfig) -> bool {
    // Only offer unambiguous labels. An identity with hidden controls or
    // leading/trailing whitespace must not look like another registration.
    let name = server.name.as_str();
    !name.is_empty()
        && name.trim() == name
        && display::label(name) == name
        && validate_oauth_server(name, server).is_ok()
        && server.url.as_deref().is_some_and(|raw| {
            reqwest::Url::parse(raw.trim()).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.has_host()
                    && url.username().is_empty()
                    && url.password().is_none()
            })
        })
}

pub(super) fn current_sign_in(server: &McpServerConfig, auth: &StoredServerAuth) -> bool {
    !auth.tokens.access_token.trim().is_empty()
        && auth.authorized_for(server.url.as_deref().unwrap_or_default())
}

pub(super) fn sign_in_hint(
    server: &McpServerConfig,
    previous: Option<&StoredServerAuth>,
) -> &'static str {
    match previous {
        Some(auth) if current_sign_in(server, auth) => " (saved sign-in)",
        Some(_) => " (saved sign-in, needs authentication)",
        None => " (not signed in)",
    }
}

pub(super) fn contains_credential(saved: &BTreeMap<String, StoredServerAuth>, name: &str) -> bool {
    saved.values().any(|account| {
        [
            Some(account.tokens.access_token.as_str()),
            account.tokens.refresh_token.as_deref(),
            account
                .client
                .as_ref()
                .and_then(|client| client.client_secret.as_deref()),
        ]
        .into_iter()
        .flatten()
        .any(|value| {
            let value = value.trim();
            !value.is_empty() && name.contains(value)
        })
    })
}

fn pick_server<'a>(
    paths: &ConfigPaths,
    servers: &'a BTreeMap<String, McpServerConfig>,
    store: &OAuthTokenStore,
) -> Result<Option<Selection<'a>>, CliError> {
    let choices: Vec<_> = servers
        .values()
        .filter(|server| selectable(server))
        .collect();
    if choices.is_empty() {
        eprintln!("No enabled OAuth-capable MCP servers configured. Add a remote server with `opencode-rs mcp add` or enable one in the global config.");
        return Ok(None);
    }
    // A visible label can repeat a token from an old or disabled registration.
    let mut saved = store.read_all_servers().map_err(store_error)?;
    let rows: Vec<_> = mcp_label::with_visibility(paths, servers, &saved, |public| {
        choices
            .iter()
            .map(|server| Choice {
                name: &server.name,
                hint: sign_in_hint(server, saved.get(&server.name)),
                private: !public(&server.name),
            })
            .collect()
    })
    .map_err(|_| {
        CliError::Message(
            "Cannot safely display MCP servers. Check your local account settings.".into(),
        )
    })?;
    let labels = Labels {
        title: "Select MCP server",
        prompt: "Choose a server number",
        empty: "No MCP servers found",
        invalid_number: "Choose a listed MCP server number.",
    };
    let Some(index) = choose_account(AccountField::McpServer, labels, &rows)? else {
        eprintln!("Cancelled.");
        return Ok(None);
    };
    let server = choices[index];
    Ok(Some(Selection {
        server,
        previous: saved.remove(&server.name),
        group: None,
    }))
}

fn verify_registration(paths: &ConfigPaths, server: &McpServerConfig) -> Result<(), CliError> {
    if !load_config(paths)
        .is_ok_and(|current| current.mcp_servers.get(&server.name) == Some(server))
    {
        return Err(CliError::Message(
            "The MCP registration changed. Review it again before signing in.".into(),
        ));
    }
    Ok(())
}

/// `opencode-rs mcp auth [server] [--no-browser] [--paste-redirect] [--timeout <seconds>]`.
pub async fn auth_command(args: McpAuthArgs) -> Result<i32, CliError> {
    let interactive =
        io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal();
    if args.paste_redirect && !interactive {
        return Err(CliError::Message(
            "--paste-redirect needs an interactive terminal for private input.".into(),
        ));
    }
    let requested = args.server.as_deref();
    if requested.is_none() && !interactive {
        return Err(CliError::Message(
            "Pass an MCP server name when running without an interactive terminal.".into(),
        ));
    }
    if requested.is_some_and(|name| name.trim().is_empty()) {
        return Err(CliError::Message(
            "choose an MCP server to sign in to".to_owned(),
        ));
    }
    if requested.is_some_and(|name| name.trim() != name) {
        return Err(CliError::Message(
            "Pass the exact MCP server name without leading or trailing whitespace.".into(),
        ));
    }
    let paths = super::mcp_add::global_paths()?;
    let store = token_store(&paths)?;
    let config = load_config(&paths).map_err(settings_error)?;
    let named = if let Some(name) = requested {
        let [label, config_path] = mcp_label::receipt(
            &paths,
            &store,
            [
                name,
                paths.global_config.to_str().unwrap_or(mcp_label::PRIVATE),
            ],
        );
        let server = config.mcp_servers.get(name).ok_or_else(|| {
            CliError::Message(format!(
                "MCP server `{label}` was not found in the global config ({config_path})"
            ))
        })?;
        validate_oauth_server(label, server)?;
        Some(server)
    } else {
        None
    };
    if args.timeout == 0 {
        return Err(CliError::Message(
            "--timeout must be at least 1 second".to_owned(),
        ));
    }
    let selection = if let Some(server) = named {
        Selection {
            server,
            previous: store.read_server(&server.name).map_err(store_error)?,
            group: None,
        }
    } else {
        let Some(choice) = pick_server(&paths, &config.mcp_servers, &store)? else {
            return Ok(EXIT_SUCCESS);
        };
        choice
    };
    authorize(args, paths, store, selection, interactive).await
}

/// The combined picker is also an API-key picker. Opening a browser from it
/// needs an independent confirmation, even on the first sign-in.
pub(super) async fn from_picker(
    paths: ConfigPaths,
    store: OAuthTokenStore,
    server: &McpServerConfig,
    previous: Option<StoredServerAuth>,
    no_browser: bool,
) -> Result<i32, CliError> {
    verify_registration(&paths, server)?;
    if store.read_server(&server.name).map_err(store_error)? != previous {
        return Err(CliError::Message(
            "The MCP sign-in changed. Review it again.".into(),
        ));
    }
    let [label] = mcp_label::receipt(&paths, &store, [&server.name]);
    let question = if no_browser {
        format!("Print a sign-in link for MCP server {label}?")
    } else {
        format!("Open a browser to sign in to MCP server {label}?")
    };
    if previous.is_none() && !super::confirm::ask(&question)? {
        eprintln!("Cancelled.");
        return Ok(EXIT_SUCCESS);
    }
    let args = McpAuthArgs {
        server: Some(server.name.clone()),
        no_browser,
        paste_redirect: false,
        timeout: 300,
    };
    authorize(
        args,
        paths,
        store,
        Selection {
            server,
            previous,
            group: None,
        },
        true,
    )
    .await
}

/// Reuse the ordinary MCP sign-in. Answers have already been discarded.
/// The group is retained solely to invalidate a changed routing decision.
pub(super) async fn from_group(
    paths: ConfigPaths,
    store: OAuthTokenStore,
    group: (&str, &McpLogin),
    server: &McpServerConfig,
    previous: Option<StoredServerAuth>,
    no_browser: bool,
) -> Result<i32, CliError> {
    let interactive = super::auth::interactive();
    if !interactive && !no_browser {
        return Err(CliError::Message(
            "A manual sign-in without a terminal needs --no-browser.".into(),
        ));
    }
    let args = McpAuthArgs {
        server: Some(server.name.clone()),
        no_browser,
        paste_redirect: false,
        timeout: 300,
    };
    authorize(
        args,
        paths,
        store,
        Selection {
            server,
            previous,
            group: Some(group),
        },
        interactive,
    )
    .await
}

async fn authorize(
    args: McpAuthArgs,
    paths: ConfigPaths,
    store: OAuthTokenStore,
    Selection {
        server,
        previous,
        group,
    }: Selection<'_>,
    interactive: bool,
) -> Result<i32, CliError> {
    let server_url = server.url.clone().unwrap_or_default();
    let name = server.name.as_str();
    let [label, store_path] = mcp_label::receipt(
        &paths,
        &store,
        [name, store.path().to_str().unwrap_or(mcp_label::PRIVATE)],
    );
    let verify = || {
        if let Some((group_name, reviewed)) = group {
            if !McpLogin::load(&paths, group_name).is_ok_and(|current| &current == reviewed) {
                return Err(CliError::Message(
                    "The MCP login group or registration changed. Review it again.".into(),
                ));
            }
            Ok(())
        } else {
            verify_registration(&paths, server)
        }
    };
    if group.is_some() {
        verify()?;
        if store.read_server(name).map_err(store_error)? != previous {
            return Err(CliError::Message(
                "The MCP sign-in changed. Review it again.".into(),
            ));
        }
        let action = if args.no_browser {
            "Print a sign-in link."
        } else {
            "Open a browser."
        };
        if interactive
            && previous.is_none()
            && !super::confirm::ask(&format!("Sign in to MCP server {label}? {action}"))?
        {
            eprintln!("Cancelled.");
            return Ok(EXIT_SUCCESS);
        }
    }
    if previous.is_some() && interactive {
        if !super::confirm::ask(&format!(
            "MCP server `{label}` has a saved sign-in. Re-authenticate?"
        ))? {
            eprintln!("Cancelled.");
            return Ok(EXIT_SUCCESS);
        }
    } else if previous.is_some() {
        eprintln!(
            "Stored OAuth tokens for MCP server `{label}` will be replaced when sign-in succeeds."
        );
    }
    if interactive {
        verify()?;
        if store.read_server(name).map_err(store_error)? != previous {
            return Err(CliError::Message(
                "The MCP sign-in changed. Review it again.".into(),
            ));
        }
    }

    let mut flow = McpOAuthFlow::new(
        name,
        server_url,
        server.oauth_config().cloned(),
        store.clone(),
    )
    .with_protocol(server.protocol)
    .with_timeout(Duration::from_secs(args.timeout));
    // On a manual sign-in the URL must occupy a complete, stationary
    // line. Only start the delayed progress line after the URL is printed.
    let printed =
        (args.no_browser && !args.paste_redirect).then(|| Arc::new(tokio::sync::Notify::new()));
    if let Some(ready) = printed.clone() {
        let label = label.to_string();
        let opener: OAuthBrowserOpener = Arc::new(move |url: &str| {
            eprintln!("Open this URL in your browser to sign in to MCP server `{label}`:");
            eprintln!("{url}");
            ready.notify_one();
            Ok(())
        });
        flow = flow.with_opener(opener);
    }

    eprintln!(
        "Starting OAuth sign-in for MCP server `{label}` (waiting up to {}s for the callback; Ctrl-C cancels)...",
        args.timeout
    );
    let receive = async {
        if args.paste_redirect {
            flow.run_with_redirect_prompt(paste::read).await
        } else {
            flow.run().await.map(Some)
        }
    };
    let sign_in = async {
        tokio::select! {
            result = receive => result.transpose(),
            Ok(()) = crate::runtime::interrupt::wait() => None,
        }
    };
    let Some(auth) = progress::during(
        sign_in,
        printed,
        interactive && !args.paste_redirect,
        &paths.data_dir,
    )
    .await
    else {
        eprintln!("OAuth sign-in cancelled; no tokens were stored.");
        return Ok(EXIT_CANCELLED);
    };
    let auth = auth.map_err(|error| {
        if label == mcp_label::PRIVATE {
            CliError::Message(
                "MCP sign-in failed. Check the MCP registration and account settings.".into(),
            )
        } else {
            store_error(error)
        }
    })?;
    verify()?;
    store
        .write_server_if_current(name, previous.as_ref(), &auth)
        .map_err(store_error)?;
    // Newly saved values can also coincide with a name or a path.
    let [label, store_path] = mcp_label::receipt(&paths, &store, [label, store_path]);
    super::write_mutation_receipt(
        io::stdout().lock(),
        format_args!(
            "Signed in to MCP server `{label}`. OAuth tokens saved to {store_path} (mode 0600)."
        ),
        "MCP sign-in succeeded and tokens were saved but printing failed.",
    )
}

/// `opencode-rs mcp logout <server>`: best-effort RFC 7009 revocation followed
/// by deletion of the reviewed sign-in only.
pub async fn logout_command(args: McpLogoutArgs) -> Result<i32, CliError> {
    // Older stores may include padded keys. Never revoke a different
    // account by normalizing a name, even after its registration is gone.
    let name = args.server.as_str();
    if name.trim().is_empty() {
        return Err(CliError::Message(
            "choose an MCP server to sign out of".to_owned(),
        ));
    }
    // The registration may have been deleted or the config may need
    // repair. A saved account can still be signed out in either case.
    let paths = super::mcp_add::global_paths()?;
    let store = token_store(&paths)?;
    let [label, store_path] = mcp_label::receipt(
        &paths,
        &store,
        [name, store.path().to_str().unwrap_or(mcp_label::PRIVATE)],
    );
    let Some(stored) = store.read_server(name).map_err(store_error)? else {
        let configured = load_config(&paths)
            .map_err(settings_error)?
            .mcp_servers
            .contains_key(name);
        let message = if configured {
            format!(
                "no stored OAuth tokens for MCP server `{label}` in {store_path}; nothing to sign out of"
            )
        } else {
            format!(
                "MCP server `{label}` was not found in the global config and has no stored OAuth tokens; nothing to sign out of"
            )
        };
        return Err(CliError::Message(message));
    };

    revoke_and_remove(
        &paths,
        &store,
        name,
        label,
        &stored,
        args.require_revocation,
    )
    .await
}

/// Selecting an item and approving its removal are separate gestures. A
/// changing registration or sign-in must not authorize another revocation.
pub(super) async fn logout_from_picker(
    paths: &ConfigPaths,
    store: &OAuthTokenStore,
    server: &McpServerConfig,
    reviewed: &StoredServerAuth,
) -> Result<i32, CliError> {
    let name = &server.name;
    let changed = || {
        CliError::Message(
            "The MCP registration or sign-in changed. Review it again before signing out.".into(),
        )
    };
    let verify = || {
        let servers = load_config(paths).map_err(|_| changed())?.mcp_servers;
        let accounts = store.read_all_servers().map_err(|_| changed())?;
        if servers.get(name) != Some(server)
            || accounts.get(name) != Some(reviewed)
            || !selectable(server)
            || !current_sign_in(server, reviewed)
            || !mcp_label::with_visibility(paths, &servers, &accounts, |visible| visible(name))
                .map_err(|_| changed())?
        {
            return Err(changed());
        }
        Ok(())
    };
    verify()?;
    if !super::confirm::ask(&format!(
        "Sign out of MCP server {name} and request token revocation?"
    ))? {
        return Err(CliError::Message("Cancelled.".into()));
    }
    verify()?;
    revoke_and_remove(paths, store, name, name, reviewed, false).await
}

async fn revoke_and_remove(
    paths: &ConfigPaths,
    store: &OAuthTokenStore,
    name: &str,
    label: &str,
    stored: &StoredServerAuth,
    require_revocation: bool,
) -> Result<i32, CliError> {
    eprintln!("Signing out of MCP server `{label}`...");
    let outcome = if require_revocation {
        let result = revoke_stored_tokens_confirmed(name, stored, REVOCATION_TIMEOUT).await;
        if !result.revoked {
            let advice = if result.attempted {
                "Review the account or retry."
            } else {
                "This sign-in has no usable revocation endpoint. Review the account on the server."
            };
            return Err(CliError::Message(format!(
                "Remote revocation was not confirmed. No local sign-in was deleted. {advice}"
            )));
        }
        result
    } else {
        revoke_stored_tokens(name, stored, REVOCATION_TIMEOUT).await
    };
    // Never delete a replacement that arrived during the remote request.
    store
        .remove_server_if_current(name, stored)
        .map_err(store_error)?;
    let [name] = mcp_label::receipt(paths, store, [label]);
    let (receipt, failed) = if outcome.attempted && outcome.revoked {
        (
            format!("Signed out of MCP server `{name}`: token revoked and local tokens deleted."),
            "The token was revoked and local tokens were deleted but printing failed.",
        )
    } else if outcome.attempted {
        let detail = outcome
            .message
            .as_deref()
            .filter(|_| name != mcp_label::PRIVATE)
            .unwrap_or("the revocation request was not accepted");
        (
            format!(
                "Signed out of MCP server `{name}` locally: local tokens deleted, but token revocation failed ({}).",
                display::label(detail)
            ),
            "Local tokens were deleted but revocation and printing failed. Review the remote account.",
        )
    } else {
        let detail = outcome
            .message
            .as_deref()
            .filter(|_| name != mcp_label::PRIVATE)
            .unwrap_or("no verified token revocation endpoint");
        (
            format!(
                "Signed out of MCP server `{name}` locally: local tokens deleted ({}).",
                display::label(detail)
            ),
            "Local tokens were deleted without revocation but printing failed. Review the remote account.",
        )
    };
    super::write_mutation_receipt(io::stdout().lock(), receipt, failed)
}
