//! `mcp auth <server>` and `mcp logout <server>`: terminal OAuth sign-in and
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
//! revocation endpoint and then **always** deletes the local token entry:
//! local sign-out succeeds even when revocation is unavailable, rejected or
//! times out. Output never contains tokens or client secrets.

use std::sync::Arc;
use std::time::Duration;

use opencode_integrations::config::{load_config, ConfigPaths, McpServerConfig};
use opencode_integrations::mcp::{
    revoke_stored_tokens, McpOAuthFlow, McpTransport, OAuthBrowserOpener, OAuthTokenStore,
    MCP_OAUTH_FILE_NAME, REVOCATION_TIMEOUT,
};

use crate::cli::{CliError, McpAuthArgs, McpLogoutArgs};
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

/// `opencode-rs mcp auth <server> [--no-browser] [--timeout <seconds>]`.
pub async fn auth_command(args: McpAuthArgs) -> Result<i32, CliError> {
    let name = args.server.trim();
    if name.is_empty() {
        return Err(CliError::Message(
            "choose an MCP server to sign in to".to_owned(),
        ));
    }
    let paths = super::mcp_add::global_paths()?;
    let store = token_store(&paths)?;
    let config = load_config(&paths)?;
    let server = config.mcp_servers.get(name).ok_or_else(|| {
        CliError::Message(format!(
            "MCP server `{name}` was not found in the global config ({})",
            paths.global_config.display()
        ))
    })?;
    validate_oauth_server(name, server)?;
    if args.timeout == 0 {
        return Err(CliError::Message(
            "--timeout must be at least 1 second".to_owned(),
        ));
    }
    let server_url = server.url.clone().unwrap_or_default();
    // Surface a malformed token store before starting an interactive flow.
    if store.read_server(name)?.is_some() {
        eprintln!(
            "Stored OAuth tokens for MCP server `{name}` will be replaced when sign-in succeeds."
        );
    }

    let mut flow = McpOAuthFlow::new(
        name,
        server_url,
        server.oauth_config().cloned(),
        store.clone(),
    )
    .with_protocol(server.protocol)
    .with_timeout(Duration::from_secs(args.timeout));
    if args.no_browser {
        let label = name.to_owned();
        let opener: OAuthBrowserOpener = Arc::new(move |url: &str| {
            eprintln!("Open this URL in your browser to sign in to MCP server `{label}`:");
            eprintln!("{url}");
            Ok(())
        });
        flow = flow.with_opener(opener);
    }

    eprintln!(
        "Starting OAuth sign-in for MCP server `{name}` (waiting up to {}s for the callback; Ctrl-C cancels)...",
        args.timeout
    );
    let auth = tokio::select! {
        result = flow.run() => result?,
        Ok(()) = crate::runtime::interrupt::wait() => {
            eprintln!("OAuth sign-in cancelled; no tokens were stored.");
            return Ok(EXIT_CANCELLED);
        }
    };
    store.write_server(name, &auth)?;
    println!(
        "Signed in to MCP server `{name}`. OAuth tokens saved to {} (mode 0600).",
        store.path().display()
    );
    Ok(EXIT_SUCCESS)
}

/// `opencode-rs mcp logout <server>`: best-effort RFC 7009 revocation followed
/// by unconditional local token deletion.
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

    eprintln!("Signing out of MCP server `{name}`...");
    let outcome = revoke_stored_tokens(name, &stored, REVOCATION_TIMEOUT).await;
    // Local deletion is unconditional: sign-out must succeed even when the
    // authorization server has no revocation endpoint or rejects the request.
    store.remove_server(name)?;
    if outcome.attempted && outcome.revoked {
        println!("Signed out of MCP server `{name}`: token revoked and local tokens deleted.");
    } else if outcome.attempted {
        let detail = outcome
            .message
            .as_deref()
            .unwrap_or("the revocation request was not accepted");
        println!(
            "Signed out of MCP server `{name}` locally: local tokens deleted, but token revocation failed ({detail})."
        );
    } else {
        let detail = outcome
            .message
            .as_deref()
            .unwrap_or("the authorization server advertised no revocation endpoint");
        println!("Signed out of MCP server `{name}` locally: local tokens deleted ({detail}).");
    }
    Ok(EXIT_SUCCESS)
}
