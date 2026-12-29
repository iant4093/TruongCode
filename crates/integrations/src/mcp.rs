//! MCP (Model Context Protocol) client and tool bridge (owned by T2.F2).
//!
//! The shared [`McpServerConfig`] / [`McpTransport`] types below are the configuration contract
//! consumed by the config loader (T2.G1) and the MCP client implementation (T2.F2). T2.F2 may add
//! client/manager types and methods but must keep these shapes compatible.
//!
//! # Overview
//!
//! [`McpManager`] connects to configured MCP servers over **Stdio** or **Streamable HTTP**, runs
//! the MCP `initialize` handshake plus `tools/list` within a per-server startup timeout
//! ([`DEFAULT_STARTUP_TIMEOUT`], 10 seconds), and exposes every discovered tool as an
//! `opencode_core::tool::Tool` ([`McpManager::tools`]). Callers such as the CLI/TUI (T2.E1) build
//! the manager from `[mcp.servers.*]` config, append [`McpManager::tools`] to the tool list handed
//! to the `AgentRunner`, and call [`McpManager::shutdown`] at exit:
//!
//! ```text
//! let manager = McpManager::new();                     // 10 s startup timeout
//! let outcomes = manager.connect_all(&servers).await;  // Vec<McpServerOutcome>, in config order
//! let tools = manager.tools();                         // Vec<Arc<dyn opencode_core::tool::Tool>>
//! manager.shutdown().await;                            // kills stdio children, ends HTTP sessions
//! ```
//!
//! Servers that fail to start or exceed the startup timeout are skipped with a `tracing::warn!`
//! and reported as [`McpServerOutcome::Failed`]; they never block or fail the remaining servers.
//! `connect_all` connects servers concurrently, so the total wait is bounded by the startup
//! timeout (plus teardown), not by the number of servers.
//!
//! # Wiring for T2.E1
//!
//! 1. Take the MCP server map produced by T2.G1's config loader (a map of [`McpServerConfig`]
//!    keyed by server name) and pass its values to [`McpManager::connect_all`]. `connect_all`
//!    honors `enabled` and reports one [`McpServerOutcome`] per input config, in input order.
//! 2. Append [`McpManager::tools`] to the built-in tools before building the `AgentRunner` (for
//!    example `AgentRunnerConfig::with_tools(...)`); no separate registry or sidecar is needed.
//! 3. Call [`McpManager::shutdown`] on exit (or let the manager drop) so stdio children are
//!    reaped and HTTP sessions are terminated. Keep the manager alive for as long as its tools
//!    may be called; `tools()` returns owned `Arc`s, but those handles fail once shutdown runs.
//!
//! # Tool naming
//!
//! Tools are namespaced as `<namespace>_<tool>`, matching OpenCode's `effectiveName` rule: every
//! character outside `[A-Za-z0-9_-]` becomes `_`, while case and hyphens are preserved. Server
//! names are normalized by [`sanitize_server_name`] (so `.` in a server name becomes `_`; an empty
//! name falls back to `server`) and the tool portion by [`sanitize_tool_name`] (an empty tool name
//! falls back to `tool`). The original MCP tool name is preserved and sent in `tools/call`.
//!
//! Sanitization can still collapse distinct names onto the same identifier. The manager resolves
//! that deterministically: when two connected servers sanitize to the same namespace, the later
//! connection gets `_2`, `_3`, ... appended to its namespace (`my_server`, `my_server_2`, ...).
//! Within one server, a tool whose sanitized name collides with an earlier tool keeps the base
//! name and later ones get `_2`, `_3`, ... appended to the tool portion (`dup_tool`, `dup_tool_2`,
//! ...), so no discovered tool is silently lost. [`namespaced_tool_name`] computes the uncollided
//! base `<sanitized_server>_<tool>` name.
//!
//! # Permissions and errors
//!
//! MCP tools are never read-only (`is_read_only() == false`). Before any `tools/call`, [`McpTool`]
//! calls `ToolContext::check_permission(PermissionAction::Mcp, <namespaced tool name>)`, matching
//! OpenCode's per-MCP-tool permission action. The `mcp` action defaults to **Ask** (onboarding
//! defaults only allow `read`, `glob`, `grep` and `subagent`; `shell = allow` does not cover MCP
//! tools) and supports global/per-project pattern rules such as `[permissions.mcp] "server_*" =
//! "allow"` or `"server_echo" = "deny"`. A denial becomes `ToolError::PermissionDenied` and no
//! request reaches the server. Invalid arguments become `ToolError::InvalidArguments`; an MCP
//! `isError: true` result becomes `ToolError::Other(<concatenated text>)`; JSON-RPC, HTTP and
//! transport failures also map to typed `ToolError`s. Tool results concatenate text content;
//! eligible image blocks become bounded still images for the runner. Supported
//! direct model routes can review embedded documents and recordings for live
//! delivery. The MCP recording permission is separate from calling the tool.
//! Resource links remain summaries. Binary payloads never become tool-call text.
//!
//! # Transports
//!
//! * **Stdio** spawns the configured command with its args, extra env and optional cwd, speaks
//!   bounded newline-delimited JSON-RPC on stdin/stdout, drains stderr without logging
//!   its potentially sensitive contents so the child never blocks on a full pipe, answers `ping`
//!   requests, and kills/reaps the child on [`McpManager::shutdown`] and on drop.
//! * **Streamable HTTP** POSTs JSON-RPC to the configured URL with the configured headers, accepts
//!   bounded `application/json` and `text/event-stream` responses (plus JSON-RPC batches).
//!   Stateless requests carry per-request metadata, method and routing headers. Legacy mode captures
//!   and echoes the `Mcp-Session-Id` header returned by `initialize`, sends `MCP-Protocol-Version`
//!   after the handshake, and sends a best-effort `DELETE` on shutdown. When a non-`initialize`
//!   request answers HTTP 404 while a session is open (the 2025-06-18 session-expiry signal), the
//!   transport starts a fresh session (`initialize` + `notifications/initialized` without the old
//!   `Mcp-Session-Id`) and retries the request once; a second 404 is reported as a normal HTTP
//!   error.
//!
//! # Prompts, resources and server instructions (T57)
//!
//! After `tools/list`, each connected server's advertised `prompts` and `resources` capabilities
//! are listed once and cached on the connection (bounded pages/items/cursors, non-fatal per
//! server, all within the startup budget): `prompts/list`, `resources/list` and best-effort
//! `resources/templates/list`. A server that does not advertise a capability is not asked, and a
//! JSON-RPC `-32601` (method not found) answer is treated as an empty list without warning spam.
//! `initialize`'s optional `instructions` string is captured per server (trimmed, 8 KiB cap) and
//! exposed through [`McpManager::instructions`] for the runtime system prompt.
//!
//! * [`McpManager::prompts`] returns cached prompt definitions with a unique composer command
//!   name (`<sanitized server>:<sanitized prompt>`); [`McpManager::get_prompt`] validates
//!   required/unknown arguments and calls `prompts/get` under a per-call timeout, rendering
//!   text and embedded text resources while summarizing images/audio/binary resources as
//!   placeholders. Messages are combined into one user prompt (assistant messages prefixed
//!   `Assistant: `), with a `MCP prompt · server/prompt` marker in
//!   [`McpPromptResult::submission_text`].
//! * [`McpManager::resource_catalog`] / [`McpManager::read_resource`] call `resources/list`,
//!   `resources/templates/list` and `resources/read` live under the same timeout. Text and
//!   blob previews share a 64 KiB budget with explicit truncation notices.
//!   For the agent tool, eligible resource images use the same separate
//!   attachment budget and metadata-stripping decoder as MCP tool results.
//!   Recordings require a separate MCP transfer decision, with a Read check
//!   for each distinct additional URI. Audio and video stay out of saved text.
//! * [`ListMcpResourcesTool`] (`list_mcp_resources`) and [`ReadMcpResourceTool`]
//!   (`read_mcp_resource`) expose the catalog/reads as read-only agent tools gated by the
//!   `Read` permission action (`mcp resources`, `mcp resources: <server>`,
//!   `mcp resource: <server>:<uri>`), so Plan/Explore keep access and user `read` rules apply.
//!
//! This is a deliberately thin JSON-RPC client built on the pinned `reqwest`/`tokio` crates rather
//! than the pinned `rmcp` 3.14 client: rmcp 3.14 negotiates the newer `2026-07-28` sessionless
//! protocol by default and drives a heavier worker/service layer; the subset needed here
//! (`initialize`, `notifications/initialized`, `tools/list`, `tools/call`, `prompts/*`,
//! `resources/*`) is small and easier to keep deterministic against local mock servers. This
//! client supports the legacy `initialize` handshake and the sessionless `2026-07-28`
//! revision. The latter uses `server/discover` and self-contained metadata on each request.
//! Elicitation, sampling and server-initiated requests beyond `ping` are not advertised.
//!
//! # OAuth for remote servers (T67)
//!
//! OAuth is handled by [`oauth`] and wired into the manager/HTTP transport:
//!
//! * `[mcp.servers.<name>.oauth]` (or `oauth = true|false`) configures an HTTP server's OAuth
//!   (`client_id`, write-only `client_secret`, `scope`, loopback `redirect_uri`,
//!   `auth_server_metadata_url`); stdio servers and `oauth = false` servers never use it.
//! * A server with no stored token is probed unauthenticated; a `401` becomes
//!   [`McpError::AuthRequired`] and the manager records `needs_auth` (the server is skipped as a
//!   non-fatal failure, never blocking other servers). A stored token is sent as `Authorization:
//!   Bearer`; expired tokens refresh silently at startup, and a mid-session `401` refreshes once
//!   and retries the original request once (concurrent `401`s share one refresh). A failed
//!   refresh marks the server `needs_auth`; the desktop settings UI then offers Sign in.
//! * Tokens live in a separate `0600` JSON file ([`MCP_OAUTH_FILE_NAME`] in the app data dir,
//!   atomic write, never in config/logs/the webview); [`McpOAuthFlow`] is the desktop-only
//!   authorization-code + PKCE S256 + loopback-callback flow (DCR or configured client,
//!   state validation, 5-minute timeout, injectable browser opener). The CLI/TUI reads the same
//!   token store and refreshes silently but has no interactive sign-in.
//! * [`McpManager::auth_status`] reports the live per-server [`McpAuthStatus`]
//!   (`none`/`needs_auth`/`authorized`); pending/error desktop overrides are layered on by the
//!   desktop host. [`McpAuthRegistry`](oauth) is internal.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

mod app_views;
mod client;
mod events;
mod forms;
mod http;
mod images;
mod limits;
mod manager;
mod modern;
pub mod oauth;
mod poll;
mod progress;
mod prompts;
mod protocol;
mod recordings;
mod resource_tool;
mod resources;
mod roots;
pub mod skills;
mod stdio;
mod timeouts;

pub use timeouts::{McpTimeout, McpTimeouts};
mod tool;
mod transport;

pub use app_views::{McpAppDocument, McpAppLink};
pub(crate) use forms::safe_form_label;
pub use forms::{
    McpForm, McpFormAnswer, McpFormHandler, McpFormOption, McpFormOrigin, McpFormOutcome,
    McpFormPrompt,
};
pub use limits::{
    MAX_ARGUMENT_NAME_CHARS, MAX_CURSOR_CHARS, MAX_HINT_CHARS, MAX_INSTRUCTIONS_BYTES,
    MAX_INSTRUCTIONS_TOTAL_BYTES, MAX_LIST_PAGES, MAX_METADATA_CHARS, MAX_MIME_CHARS,
    MAX_NAME_CHARS, MAX_PROMPTS_PER_SERVER, MAX_PROMPT_ARGUMENTS, MAX_PROMPT_ARGUMENT_BYTES,
    MAX_PROMPT_ARGUMENT_CHARS, MAX_PROMPT_MESSAGES, MAX_PROMPT_MESSAGE_BYTES,
    MAX_PROMPT_NAME_CHARS, MAX_PROMPT_TOTAL_BYTES, MAX_RESOURCES_PER_SERVER, MAX_RESOURCE_CONTENTS,
    MAX_RESOURCE_READ_BYTES, MAX_RESOURCE_TEMPLATES_PER_SERVER, MAX_RESOURCE_URI_CHARS,
};
pub use manager::{
    render_instructions_section, McpCatalogChange, McpCatalogChangeKind, McpManager,
    McpResourceSubscription, McpServerInfo, McpServerInstructions, McpServerOutcome,
    McpSkillBinding, McpSkillSource, McpToolInventory, DEFAULT_REQUEST_TIMEOUT,
};
pub use oauth::{
    revoke_stored_tokens, McpAuthState, McpAuthStatus, McpOAuthFlow, OAuthBrowserOpener,
    OAuthError, OAuthTokenStore, RevocationOutcome, StoredOAuthClient, StoredServerAuth,
    StoredTokens, MCP_OAUTH_FILE_NAME, REVOCATION_TIMEOUT,
};
pub use poll::{PollMcpEventsTool, POLL_MCP_EVENTS_TOOL};
pub use prompts::{
    McpPromptArgument, McpPromptInfo, McpPromptMessage, McpPromptResult, McpPromptRole,
};
pub use resource_tool::{
    ListMcpEventsTool, ListMcpResourcesTool, ReadMcpResourceTool, SubscribeMcpResourceTool,
    UnsubscribeMcpResourceTool, LIST_MCP_EVENTS_TOOL, LIST_MCP_RESOURCES_TOOL,
    READ_MCP_RESOURCE_TOOL, SUBSCRIBE_MCP_RESOURCE_TOOL, UNSUBSCRIBE_MCP_RESOURCE_TOOL,
};
pub use resources::{
    McpResourceCatalog, McpResourceContent, McpResourceInfo, McpResourceRead,
    McpResourceTemplateInfo, McpServerFailure,
};
pub use tool::McpTool;

/// Default per-server startup timeout (10 seconds).
///
/// It bounds the `initialize` + `notifications/initialized` + `tools/list` handshake for one
/// server. A server that misses the deadline is killed (stdio) or abandoned (HTTP) and skipped.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// MCP protocol revision advertised in `initialize` (the 2025-06-18 Streamable HTTP revision).
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

/// Revision used for self-contained requests after `server/discover`.
pub const MODERN_PROTOCOL_VERSION: &str = "2026-07-28";

/// Protocol preference from the trusted global MCP registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpProtocol {
    /// Discover first. Fall back only during initial protocol negotiation.
    #[serde(rename = "auto")]
    Auto,
    /// Use only the session-based handshake.
    #[serde(rename = "legacy")]
    Legacy,
    /// Require a sessionless 2026-07-28 endpoint.
    #[serde(rename = "2026-07-28")]
    Modern,
}

/// Transport for one MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    /// Child process speaking JSON-RPC over stdin/stdout.
    Stdio,
    /// MCP Streamable HTTP endpoint.
    #[serde(rename = "streamable_http", alias = "http")]
    StreamableHttp,
}

fn default_true() -> bool {
    true
}

/// OAuth settings for a remote (Streamable HTTP) MCP server (T67).
///
/// Written as an `[mcp.servers.<name>.oauth]` table in the **global** config.
/// Every field is optional: with no `client_id` the client registers itself
/// dynamically (RFC 7591) at the authorization server, and the loopback
/// callback is `http://127.0.0.1:<ephemeral port>/callback` unless
/// `redirect_uri` pins one (`http://127.0.0.1:<port>/<path>` or
/// `http://localhost:<port>/<path>`).
///
/// `client_secret` is a write-only secret: the desktop settings DTO reports
/// only whether one is configured, and logs/errors never echo it. Tokens are
/// never stored here — they live in the separate `0600` OAuth token file.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOAuthConfig {
    /// Pre-registered OAuth client id. When absent, dynamic client
    /// registration is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// Pre-registered OAuth client secret (write-only; `client_secret_post` /
    /// `client_secret_basic` is selected from authorization-server metadata).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Space-separated scope requested at authorization and refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Optional pre-registered loopback redirect URI
    /// (`http://127.0.0.1:<port>/<path>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    /// Optional explicit authorization-server metadata document URL (RFC 8414
    /// or OpenID Connect discovery shape) for servers that do not publish
    /// protected-resource metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_server_metadata_url: Option<String>,
}

impl std::fmt::Debug for McpOAuthConfig {
    /// Redacted debug output: `client_secret` never appears in logs or panics.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpOAuthConfig")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("scope", &self.scope)
            .field("redirect_uri", &self.redirect_uri)
            .field("auth_server_metadata_url", &self.auth_server_metadata_url)
            .finish()
    }
}

/// The `oauth` key of one MCP server entry: `true`/`false` or a settings table.
///
/// * absent — OAuth is detected automatically for HTTP servers (a `401` makes
///   the server `needs_auth` and the UI offers Sign in);
/// * `oauth = false` — OAuth is disabled for this server: a `401` is a normal
///   connection failure (use configured `headers`, for example a static token);
/// * `oauth = true` or `[mcp.servers.<name>.oauth]` — OAuth is enabled with
///   optional pre-registered client settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum McpOAuthSetting {
    /// `oauth = true` (auto discovery + dynamic registration, or use stored
    /// client registration/tokens) or `oauth = false` (disable OAuth).
    Enabled(bool),
    /// `[mcp.servers.<name>.oauth]` settings table.
    Config(McpOAuthConfig),
}

impl McpOAuthSetting {
    /// True unless this is the explicit `oauth = false` opt-out.
    pub fn is_enabled(&self) -> bool {
        !matches!(self, McpOAuthSetting::Enabled(false))
    }

    /// The settings table, when one is configured (not a bare boolean).
    pub fn config(&self) -> Option<&McpOAuthConfig> {
        match self {
            McpOAuthSetting::Config(config) => Some(config),
            McpOAuthSetting::Enabled(_) => None,
        }
    }
}

/// Parse one raw `oauth` TOML value (`bool` or table) into [`McpOAuthSetting`].
///
/// Shared by the runtime config loader and the desktop settings editor so both
/// accept the same shapes and report the same clean error.
pub fn oauth_setting_from_value(value: &toml::Value) -> Result<McpOAuthSetting, String> {
    match value {
        toml::Value::Boolean(enabled) => Ok(McpOAuthSetting::Enabled(*enabled)),
        toml::Value::Table(table) => table
            .clone()
            .try_into::<McpOAuthConfig>()
            .map(McpOAuthSetting::Config)
            .map_err(|error| format!("invalid `oauth` settings: {error}")),
        other => Err(format!(
            "`oauth` must be a boolean or a table, found {}",
            other.type_str()
        )),
    }
}

/// One `[mcp.servers.<name>]` entry in `config.toml` / `opencode.toml`.
///
/// `name` is the map key from config (the loader fills it in). Stdio servers use
/// `command`/`args`/`env`/`cwd`; Streamable HTTP servers use `url`/`headers`
/// and optionally `oauth` (T67; never on stdio servers — ignored there).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Sanitized/unprefixed server name; loader fills this from the config map key.
    #[serde(default)]
    pub name: String,
    pub transport: McpTransport,
    /// Omitted for existing registrations, which try `initialize` first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<McpProtocol>,
    /// Optional per-phase limits, in milliseconds. Only trusted settings
    /// can supply these. Missing phases use the manager's own defaults.
    #[serde(default, skip_serializing_if = "McpTimeouts::is_empty")]
    pub timeout: McpTimeouts,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
    /// Explicitly expose the registered local working directory via roots/list.
    /// This never follows the active workspace or applies to a remote server.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub share_cwd: bool,
    /// Allow this trusted registration to negotiate the MCP Skills extension.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skills: bool,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// OAuth settings for a remote server (`oauth = true|false` or an
    /// `[oauth]` table). `None` means OAuth auto-detection on HTTP 401.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpOAuthSetting>,
}

impl McpServerConfig {
    /// Check a proposed stdio root locally, without starting a process.
    pub fn can_share_cwd(directory: &std::path::Path) -> bool {
        roots::Root::open(directory).is_some()
    }

    /// True when OAuth may be used for this server: Streamable HTTP and not
    /// explicitly disabled with `oauth = false`. Stdio servers never use OAuth.
    pub fn oauth_enabled(&self) -> bool {
        self.transport == McpTransport::StreamableHttp
            && self.oauth.as_ref().is_none_or(McpOAuthSetting::is_enabled)
    }

    /// The configured OAuth settings table, when one exists.
    pub fn oauth_config(&self) -> Option<&McpOAuthConfig> {
        self.oauth.as_ref().and_then(McpOAuthSetting::config)
    }

    /// Build an enabled stdio server config.
    ///
    /// `args`, `env` and `cwd` are left empty for the caller to fill in.
    pub fn stdio(name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            transport: McpTransport::Stdio,
            protocol: None,
            timeout: McpTimeouts::default(),
            command: Some(command.into()),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            share_cwd: false,
            skills: false,
            url: None,
            headers: BTreeMap::new(),
            enabled: true,
            oauth: None,
        }
    }

    /// Build an enabled Streamable HTTP server config.
    ///
    /// `headers` is left empty for the caller to fill in (for example an `Authorization` header).
    pub fn streamable_http(name: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            transport: McpTransport::StreamableHttp,
            protocol: None,
            timeout: McpTimeouts::default(),
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            share_cwd: false,
            skills: false,
            url: Some(url.into()),
            headers: BTreeMap::new(),
            enabled: true,
            oauth: None,
        }
    }
}

/// Normalize an MCP server name into a tool namespace.
///
/// Matches OpenCode's normalization: every character outside `[A-Za-z0-9_-]` is replaced with
/// `_`, while case and hyphens are preserved (so `.` in a server name becomes `_`). An empty
/// result falls back to `server`. See the module documentation for how the manager resolves
/// namespaces that collide after sanitization.
pub fn sanitize_server_name(name: &str) -> String {
    let mut sanitized = sanitize_component(name);
    if sanitized.is_empty() {
        sanitized.push_str("server");
    }
    sanitized
}

/// Normalize an MCP tool name for use inside a provider-facing tool name.
///
/// Uses the same rule as [`sanitize_server_name`] (characters outside `[A-Za-z0-9_-]` become `_`;
/// case and hyphens are preserved), with an empty result falling back to `tool` so the namespaced
/// name never ends in a bare `_`. The original name is kept for `tools/call`.
pub fn sanitize_tool_name(tool: &str) -> String {
    let sanitized = sanitize_component(tool);
    if sanitized.is_empty() {
        "tool".to_owned()
    } else {
        sanitized
    }
}

/// Compute the uncollided base `<sanitized_server>_<tool>` name.
///
/// When [`McpManager`] detects that two connected servers sanitize to the same namespace, the later
/// server's namespace gains a `_2`, `_3`, ... suffix, so the names returned by this helper may
/// differ from the manager-assigned name for a colliding server.
pub fn namespaced_tool_name(server: &str, tool: &str) -> String {
    format!(
        "{}_{}",
        sanitize_server_name(server),
        sanitize_tool_name(tool)
    )
}

fn sanitize_component(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

/// Typed failures produced by the MCP manager, transports and tool bridge.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum McpError {
    /// The server is disabled in configuration (`enabled = false`).
    #[error("MCP server `{server}` is disabled")]
    Disabled {
        /// Configured server name (or `server` when the name was empty).
        server: String,
    },
    /// `initialize` + `tools/list` did not finish within the configured startup timeout.
    #[error("MCP server `{server}` did not finish startup within {timeout:?}")]
    StartupTimeout {
        /// Configured server name.
        server: String,
        /// The startup timeout that elapsed.
        timeout: Duration,
    },
    /// Spawning the stdio child process failed (for example, the command does not exist).
    #[error("failed to start MCP server `{server}`: {message}")]
    Spawn {
        /// Configured server name.
        server: String,
        /// Underlying spawn diagnostic.
        message: String,
    },
    /// The server config is missing required fields or contains invalid values.
    #[error("invalid MCP server config for `{server}`: {message}")]
    InvalidConfig {
        /// Configured server name.
        server: String,
        /// What is wrong with the configuration.
        message: String,
    },
    /// The stdio child or HTTP connection closed before a response arrived.
    #[error("MCP server `{server}` closed the connection: {message}")]
    TransportClosed {
        /// Configured server name.
        server: String,
        /// Why the transport is considered closed.
        message: String,
    },
    /// Malformed or unexpected JSON-RPC payload.
    #[error("MCP protocol error: {0}")]
    Protocol(String),
    /// HTTP endpoint rejected the handshake before negotiation completed.
    #[error("MCP endpoint rejected {method} (HTTP {status})")]
    HandshakeRejected {
        /// Only discovery and initialize can cause a fallback.
        method: &'static str,
        /// HTTP status code.
        status: u16,
    },
    /// A modern HTTP server confirmed it rejected this exact tool call
    /// before execution because its routing headers did not match.
    #[error("MCP tool routing headers changed. Review the updated tools before retrying.")]
    HeaderMismatch,
    /// The server answered a request with a JSON-RPC error object.
    #[error("MCP error response {code}: {message}")]
    Rpc {
        /// JSON-RPC error code.
        code: i64,
        /// JSON-RPC error message.
        message: String,
    },
    /// HTTP transport failure (network error, non-2xx status, unreadable body).
    #[error("MCP HTTP error: {0}")]
    Http(String),
    /// I/O failure while writing to a stdio transport.
    #[error("MCP i/o error: {0}")]
    Io(String),
    /// A connected server did not answer `operation` within the per-call timeout.
    #[error("MCP server `{server}` did not answer {operation} within {timeout:?}")]
    RequestTimeout {
        /// Configured server name.
        server: String,
        /// Operation label (for example `prompts/get` or `resources/read`).
        operation: &'static str,
        /// The per-call timeout that elapsed.
        timeout: Duration,
    },
    /// An MCP operation failed with server/operation context.
    #[error("MCP server `{server}` {operation} failed: {message}")]
    Operation {
        /// Configured server name.
        server: String,
        /// Operation label (for example `prompts/get` or `resources/read`).
        operation: &'static str,
        /// Underlying diagnostic (secret-free).
        message: String,
    },
    /// A prompt or resource operation named a server that is not connected.
    #[error("MCP server `{server}` is not connected")]
    ServerNotConnected {
        /// Requested server name.
        server: String,
    },
    /// Prompt arguments were missing, unknown or over the caps.
    #[error("MCP prompt `{server}:{prompt}`: {message}")]
    InvalidPromptArguments {
        /// Configured server name.
        server: String,
        /// Original prompt name.
        prompt: String,
        /// User-facing validation message including usage.
        message: String,
    },
    /// The server answered HTTP 401 and OAuth could not produce a usable
    /// token (never signed in, expired without a refresh token, or the refresh
    /// token was rejected). The server is skipped as `needs_auth`, never fatal;
    /// sign in from Settings → MCP servers.
    #[error("{message}")]
    AuthRequired {
        /// Configured server name.
        server: String,
        /// Clean, secret-free user-facing message (names the server and the
        /// next step).
        message: String,
    },
    /// No MCP servers are currently connected.
    #[error("No MCP servers are connected.")]
    NoServersConnected,
    /// The requested resource is not available on the target server(s).
    #[error("MCP resource `{uri}` is not available: {message}")]
    ResourceNotAvailable {
        /// Requested resource URI.
        uri: String,
        /// Clean explanation (server without resources, rejected URI, per-server failures).
        message: String,
    },
    /// A resource URI was empty, too long or contained control characters.
    #[error("invalid MCP resource URI: {message}")]
    InvalidResourceUri {
        /// What is wrong with the URI.
        message: String,
    },
}
