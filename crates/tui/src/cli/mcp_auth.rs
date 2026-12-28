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
//! when revocation is unavailable, rejected or times out. A newer sign-in
//! survives. Output never contains tokens or client secrets.

mod progress;

use std::collections::BTreeMap;
use std::io::{self, IsTerminal};
use std::sync::Arc;
use std::time::Duration;

use opencode_integrations::config::{load_config, ConfigPaths, McpLogin, McpServerConfig};
use opencode_integrations::mcp::{
    revoke_stored_tokens, McpOAuthFlow, McpTransport, OAuthBrowserOpener, OAuthTokenStore,
    StoredServerAuth, MCP_OAUTH_FILE_NAME, REVOCATION_TIMEOUT,
};

use crate::cli::auth_picker::{choose_account, AccountField, Choice, Labels};
use crate::cli::{display, CliError, McpAuthArgs, McpLogoutArgs};
use crate::runtime::{EXIT_CANCELLED, EXIT_SUCCESS};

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
    let mut saved = store.read_all_servers()?;
    let rows: Vec<_> = choices
        .iter()
        .map(|server| {
            let hint = sign_in_hint(server, saved.get(&server.name));
            let private = contains_credential(&saved, &server.name);
            Choice {
                name: &server.name,
                hint,
                private,
            }
        })
        .collect();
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

/// `opencode-rs mcp auth [server] [--no-browser] [--timeout <seconds>]`.
pub async fn auth_command(args: McpAuthArgs) -> Result<i32, CliError> {
    let interactive =
        io::stdin().is_terminal() && io::stdout().is_terminal() && io::stderr().is_terminal();
    let requested = args.server.as_deref().map(str::trim);
    if requested.is_none() && !interactive {
        return Err(CliError::Message(
            "Pass an MCP server name when running without an interactive terminal.".into(),
        ));
    }
    if requested == Some("") {
        return Err(CliError::Message(
            "choose an MCP server to sign in to".to_owned(),
        ));
    }
    let paths = super::mcp_add::global_paths()?;
    let store = token_store(&paths)?;
    let config = load_config(&paths)?;
    let named = if let Some(name) = requested {
        let server = config.mcp_servers.get(name).ok_or_else(|| {
            CliError::Message(format!(
                "MCP server `{}` was not found in the global config ({})",
                display::label(name),
                display::label(&paths.global_config.to_string_lossy())
            ))
        })?;
        validate_oauth_server(name, server)?;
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
            previous: store.read_server(&server.name)?,
            group: None,
        }
    } else {
        let Some(choice) = pick_server(&config.mcp_servers, &store)? else {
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
) -> Result<i32, CliError> {
    verify_registration(&paths, server)?;
    if store.read_server(&server.name)? != previous {
        return Err(CliError::Message(
            "The MCP sign-in changed. Review it again.".into(),
        ));
    }
    if previous.is_none()
        && !super::confirm::ask(&format!(
            "Open a browser to sign in to MCP server {}?",
            display::label(&server.name)
        ))?
    {
        eprintln!("Cancelled.");
        return Ok(EXIT_SUCCESS);
    }
    let args = McpAuthArgs {
        server: Some(server.name.clone()),
        no_browser: false,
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
    let label = display::label(name);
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
        if store.read_server(name)? != previous {
            return Err(CliError::Message(
                "The MCP sign-in changed. Review it again.".into(),
            ));
        }
        if interactive
            && previous.is_none()
            && !super::confirm::ask(&format!("Sign in to MCP server {label}?"))?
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
        if store.read_server(name)? != previous {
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
    let printed = args
        .no_browser
        .then(|| Arc::new(tokio::sync::Notify::new()));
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
    let sign_in = async {
        tokio::select! {
            result = flow.run() => Some(result),
            Ok(()) = crate::runtime::interrupt::wait() => None,
        }
    };
    let Some(auth) = progress::during(sign_in, printed, interactive, &paths.data_dir).await else {
        eprintln!("OAuth sign-in cancelled; no tokens were stored.");
        return Ok(EXIT_CANCELLED);
    };
    let auth = auth?;
    verify()?;
    store.write_server_if_current(name, previous.as_ref(), &auth)?;
    super::write_mutation_receipt(
        io::stdout().lock(),
        format_args!(
            "Signed in to MCP server `{label}`. OAuth tokens saved to {} (mode 0600).",
            display::label(&store.path().to_string_lossy())
        ),
        "MCP sign-in succeeded and tokens were saved but printing failed.",
    )
}

/// `opencode-rs mcp logout <server>`: best-effort RFC 7009 revocation followed
/// by deletion of the reviewed sign-in only.
pub async fn logout_command(args: McpLogoutArgs) -> Result<i32, CliError> {
    let name = args.server.trim();
    if name.is_empty() {
        return Err(CliError::Message(
            "choose an MCP server to sign out of".to_owned(),
        ));
    }
    // The registration may have been deleted or the config may need
    // repair. A saved account can still be signed out in either case.
    let store = token_store(&ConfigPaths::from_env(".")?)?;
    let Some(stored) = store.read_server(name)? else {
        let paths = super::mcp_add::global_paths()?;
        let configured = load_config(&paths)?.mcp_servers.contains_key(name);
        let message = if configured {
            format!(
                "no stored OAuth tokens for MCP server `{name}` in {}; nothing to sign out of",
                store.path().display()
            )
        } else {
            format!(
                "MCP server `{name}` was not found in the global config and has no stored OAuth tokens; nothing to sign out of"
            )
        };
        return Err(CliError::Message(message));
    };

    let label = display::label(name);
    eprintln!("Signing out of MCP server `{label}`...");
    let outcome = revoke_stored_tokens(name, &stored, REVOCATION_TIMEOUT).await;
    // A failed revocation still permits local sign-out. Another process
    // replacing the reviewed sign-in while we waited does not.
    store.remove_server_if_current(name, &stored)?;
    let name = label;
    let (receipt, failed) = if outcome.attempted && outcome.revoked {
        (
            format!("Signed out of MCP server `{name}`: token revoked and local tokens deleted."),
            "The token was revoked and local tokens were deleted but printing failed.",
        )
    } else if outcome.attempted {
        let detail = outcome
            .message
            .as_deref()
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
            .unwrap_or("the authorization server advertised no revocation endpoint");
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
