//! OAuth 2.1 authorization-code + PKCE for remote MCP servers (T67).
//!
//! The MCP client (T26/T35/T57) only ever sent configured headers. Hosted MCP
//! servers commonly require OAuth instead: the server answers `401` with a
//! `WWW-Authenticate: Bearer resource_metadata="…"` challenge, and the client
//! discovers the authorization server (RFC 9728 protected-resource metadata +
//! RFC 8414 / OpenID Connect authorization-server metadata), registers itself
//! dynamically when no pre-registered `client_id` is configured (RFC 7591),
//! runs an authorization-code flow with **PKCE S256** against a loopback
//! callback (`http://127.0.0.1:<ephemeral port>/callback`), exchanges the code
//! for tokens, and refreshes them when they expire or a request is rejected
//! with `401`.
//!
//! # What lives where
//!
//! * **Configuration** — `[mcp.servers.<name>.oauth]` in the **global**
//!   config: optional `client_id`, `client_secret` (write-only), `scope`,
//!   `redirect_uri` (pre-registered loopback) and `auth_server_metadata_url`;
//!   `oauth = true` / `oauth = false` are also accepted. Project-scoped MCP
//!   entries remain ignored, so a workspace can never inject OAuth settings.
//!   The registration's protocol preference also applies when requesting
//!   a protected-resource challenge before sign-in or token refresh.
//! * **Tokens** — a separate `0600` JSON file (`mcp-oauth.json`, next to
//!   `auth.toml` in `$XDG_DATA_HOME/opencode-rs`, atomic temp-file + rename,
//!   never in the repo, config, logs or webview). Each server entry holds the
//!   access token, optional refresh token, absolute expiry, the client
//!   registration and the discovered endpoints. Tokens are bound to the
//!   server URL (a changed URL never receives the old token).
//! * **Runtime** — `HttpOAuth` (crate-private) is attached to the Streamable HTTP transport
//!   for OAuth-enabled servers: it adds `Authorization: Bearer <access>`,
//!   refreshes ahead of expiry, and on `401` refreshes once and retries the
//!   original request once. A failed refresh marks the server `needs_auth`
//!   instead of failing fatally. A server with no stored token is probed
//!   unauthenticated; a `401` becomes [`super::McpError::AuthRequired`], which
//!   the manager reports as a skipped server plus a `needs_auth` status.
//! * **Interactive flow** — [`McpOAuthFlow`] is shared by the desktop sign-in
//!   (T67) and the CLI `opencode-rs mcp auth <server>` command (T93); the TUI
//!   does not open a browser. It binds the loopback listener, runs discovery
//!   and client registration, validates the authorization URL, opens the
//!   system browser through an injectable opener (the CLI's `--no-browser`
//!   prints the URL instead), waits up to five minutes for the callback,
//!   validates `state`, exchanges the code (the `code_verifier` never leaves
//!   this process) and returns the tokens to store. The callback page never
//!   contains a token; the code is not echoed.
//!
//! # Honest limits
//!
//! No device-code flow (browser/loopback or `--no-browser` URL copy only); no
//! dynamic scope UI (set `scope` in config); the loopback redirect must be
//! `http://127.0.0.1:<port>/…` / `localhost`; no RFC 8707 resource-indicator
//! variant other than the MCP server URL; token refresh is serialized inside
//! one process (the atomic file write keeps concurrent processes from
//! corrupting the store, but two processes refreshing the same rotating token
//! can still race).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use opencode_core::now_millis;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE,
};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::{modern, protocol, McpOAuthConfig, McpProtocol};

/// File name of the OAuth token store (inside the app data directory, next to
/// `auth.toml`). Never committed, never inside the repository.
pub const MCP_OAUTH_FILE_NAME: &str = "mcp-oauth.json";

/// Default wall-clock budget for one interactive sign-in (5 minutes).
pub const DEFAULT_OAUTH_TIMEOUT: Duration = Duration::from_secs(300);
/// Timeout for each discovery/metadata HTTP request.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for token/registration HTTP requests.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(15);
/// Default timeout for the best-effort RFC 7009 revocation POST on sign-out (T87).
pub const REVOCATION_TIMEOUT: Duration = Duration::from_secs(3);
/// Hard cap on any OAuth HTTP response body (metadata, registration, tokens).
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// Refresh a token this close to expiry (or when it is already expired).
const REFRESH_LEEWAY_MS: i64 = 30_000;
/// Cap on the callback request head we are willing to read.
const MAX_CALLBACK_REQUEST_BYTES: usize = 16 * 1024;
/// Maximum accepted access/refresh token length (defensive; tokens are tiny).
const MAX_TOKEN_CHARS: usize = 16 * 1024;
/// Loopback path used when no explicit `redirect_uri` is configured.
const DEFAULT_CALLBACK_PATH: &str = "/callback";

// ---------------------------------------------------------------------------
// Errors and auth status
// ---------------------------------------------------------------------------

/// Broad category of an [`OAuthError`] (used to decide whether a stored
/// credential is dead and should be removed, and to keep messages clean).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthErrorKind {
    /// Invalid local configuration or server URL.
    Config,
    /// Metadata discovery failed or returned unsafe/invalid URLs.
    Discovery,
    /// Dynamic client registration failed.
    Registration,
    /// The authorization request/callback failed for a local reason.
    Authorization,
    /// The authorization server/user denied the request (`error=…`).
    Denied,
    /// No callback arrived within the timeout.
    Timeout,
    /// The callback `state` did not match the pending sign-in.
    StateMismatch,
    /// Token endpoint or refresh failed for a transient/protocol reason.
    Token,
    /// The token endpoint rejected the grant/client (dead credential).
    Rejected,
    /// Reading/writing the token store failed.
    Storage,
    /// The system browser could not be launched.
    Browser,
    /// OAuth is not applicable/enabled for this server.
    NotApplicable,
    /// A discovery/registration/token request failed at the HTTP level.
    Http,
}

/// Typed, secret-free OAuth failure. `Display` is the clean user-facing line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct OAuthError {
    kind: OAuthErrorKind,
    // Set only on a typed rejection from the token endpoint. Callback
    // messages and raw response text cannot invalidate a registration.
    client_rejected: bool,
    message: String,
}

impl OAuthError {
    fn new(kind: OAuthErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            client_rejected: false,
            message: message.into(),
        }
    }

    /// Broad category of the failure.
    pub fn kind(&self) -> OAuthErrorKind {
        self.kind
    }

    /// Clean user-facing message (never contains tokens or client secrets).
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Construct a browser-opener failure (used by the system opener and by
    /// embedders/tests that inject their own opener).
    pub fn browser(message: impl Into<String>) -> Self {
        Self::new(OAuthErrorKind::Browser, message)
    }

    /// True when the authorization server rejected the grant/client, so the
    /// stored credential is dead and only a new sign-in helps.
    pub fn is_rejected(&self) -> bool {
        self.kind == OAuthErrorKind::Rejected
    }
}

/// OAuth state of one configured MCP server, exposed to the settings UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAuthState {
    /// No OAuth is in play (stdio, `oauth = false`, or HTTP connected without
    /// needing a token).
    None,
    /// The server requires OAuth and there is no usable token — offer Sign in.
    NeedsAuth,
    /// An interactive sign-in is in progress (desktop).
    Pending,
    /// A token is stored for this server.
    Authorized,
    /// The last sign-in attempt or refresh failed; the message says why.
    Error,
}

/// Auth status of one MCP server (state + clean message, never tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAuthStatus {
    /// Current auth state.
    pub state: McpAuthState,
    /// Clean user-facing detail (why sign-in is needed / what failed), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl McpAuthStatus {
    /// `none` — no OAuth involved.
    pub fn none() -> Self {
        Self {
            state: McpAuthState::None,
            message: None,
        }
    }

    /// `needs_auth` with a clean next-step message.
    pub fn needs_auth(message: impl Into<String>) -> Self {
        Self {
            state: McpAuthState::NeedsAuth,
            message: Some(message.into()),
        }
    }

    /// `pending` — browser sign-in in progress.
    pub fn pending(message: impl Into<String>) -> Self {
        Self {
            state: McpAuthState::Pending,
            message: Some(message.into()),
        }
    }

    /// `authorized` — a token is stored.
    pub fn authorized() -> Self {
        Self {
            state: McpAuthState::Authorized,
            message: None,
        }
    }

    /// `error` with a clean explanation.
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            state: McpAuthState::Error,
            message: Some(message.into()),
        }
    }
}

impl Default for McpAuthStatus {
    fn default() -> Self {
        Self::none()
    }
}

// ---------------------------------------------------------------------------
// Config / token store shapes
// ---------------------------------------------------------------------------

/// Tokens for one server as persisted in the OAuth token file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StoredTokens {
    /// Bearer access token. Never logged or sent to the frontend.
    pub access_token: String,
    /// Refresh token, when the authorization server issued one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Token type; only `Bearer` is supported (case-insensitive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    /// Granted scope (response `scope`, else the requested scope).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Absolute expiry in Unix epoch milliseconds. `None` = unknown lifetime, so
    /// the token is sent until a `401` decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

impl std::fmt::Debug for StoredTokens {
    /// Redacted debug output: tokens never appear in logs or panic messages.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredTokens")
            .field(
                "access_token",
                &if self.access_token.is_empty() {
                    None
                } else {
                    Some("<redacted>")
                },
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl StoredTokens {
    /// True when the access token is expired or about to expire.
    fn is_expiring(&self, now: i64) -> bool {
        self.expires_at
            .is_some_and(|expires_at| expires_at <= now.saturating_add(REFRESH_LEEWAY_MS))
    }
}

/// OAuth client identity used with the authorization server (from config or
/// dynamic client registration). The secret is persisted only inside the `0600`
/// token file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredOAuthClient {
    /// Client id.
    pub client_id: String,
    /// Client secret, when the client is confidential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Redirect URIs registered for this client.
    #[serde(default)]
    pub redirect_uris: Vec<String>,
    /// `none`, `client_secret_post` or `client_secret_basic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint_auth_method: Option<String>,
}

impl std::fmt::Debug for StoredOAuthClient {
    /// Redacted debug output: the client secret never appears in logs.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StoredOAuthClient")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field("redirect_uris", &self.redirect_uris)
            .field(
                "token_endpoint_auth_method",
                &self.token_endpoint_auth_method,
            )
            .finish()
    }
}

/// Discovered authorization-server endpoints for one server, persisted so a
/// silent refresh does not need to re-run discovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredDiscovery {
    /// Authorization endpoint (RFC 8414).
    pub authorization_endpoint: String,
    /// Token endpoint (RFC 8414).
    pub token_endpoint: String,
    /// Dynamic client registration endpoint, when advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_endpoint: Option<String>,
    /// Token revocation endpoint, when advertised (best-effort sign-out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_endpoint: Option<String>,
    /// Issuer identifier, when advertised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    /// Protected resource identifier sent as the RFC 8707 `resource` parameter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
}

/// Everything stored for one authorized MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredServerAuth {
    /// Resource server URL this credential was issued for (tokens never cross
    /// a URL change).
    pub server_url: String,
    /// RFC 8707 resource indicator used when the token was issued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    /// Current tokens.
    pub tokens: StoredTokens,
    /// OAuth client used for this server (DCR registration or configured id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<StoredOAuthClient>,
    /// Discovered endpoints used for refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<StoredDiscovery>,
    /// Last save time (Unix epoch milliseconds).
    #[serde(default)]
    pub updated_at: i64,
}

impl StoredServerAuth {
    fn matches_url(&self, server_url: &str) -> bool {
        self.server_url == server_url
    }

    fn registered_client(&self, target: &Discovery, redirect: &str) -> Option<&StoredOAuthClient> {
        // A resource URL can be delegated to a new authorization server.
        // An old client secret may never travel to that server.
        let saved = self.discovery.as_ref()?;
        let client = self.client.as_ref()?;
        (saved.issuer.as_ref()? == target.issuer.as_ref()?
            && saved.token_endpoint == target.token_endpoint
            && saved.authorization_endpoint == target.authorization_endpoint
            && self.resource.as_deref() == Some(target.resource.as_str())
            && client.redirect_uris.iter().any(|uri| uri == redirect))
        .then_some(client)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, StoredServerAuth>,
}

/// `0600` JSON token store for MCP OAuth credentials.
///
/// Handles share the in-process store lock, even when opened separately. Reads tolerate a
/// missing file; a malformed file is a clean [`OAuthErrorKind::Storage`] error
/// (never a panic, never silently overwritten). Writes go to a sibling temp
/// file created with mode `0600`, are `fsync`ed, then atomically renamed over
/// the target; the last server entry removal deletes the file.
#[derive(Debug, Clone)]
pub struct OAuthTokenStore {
    path: PathBuf,
}

impl OAuthTokenStore {
    /// Bind a store to an explicit path (tests/embedders).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Default token file: `<data_dir>/mcp-oauth.json` from the environment
    /// (`$XDG_DATA_HOME/opencode-rs` on Unix, `%LOCALAPPDATA%\opencode-rs` on
    /// Windows — the same directory as `auth.toml`).
    pub fn default_store() -> Option<Self> {
        default_store_path().map(Self::new)
    }

    /// Path of the token file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Read one server entry (`None` when the file or entry is absent).
    pub fn read_server(&self, server: &str) -> Result<Option<StoredServerAuth>, OAuthError> {
        let _guard = Self::lock();
        let file = self.load()?;
        Ok(file.servers.get(server).cloned())
    }

    /// Names of every server with a stored entry.
    pub fn servers(&self) -> Result<Vec<String>, OAuthError> {
        let _guard = Self::lock();
        Ok(self.load()?.servers.into_keys().collect())
    }

    /// Insert/replace one server entry and persist atomically (`0600`).
    pub fn write_server(&self, server: &str, auth: &StoredServerAuth) -> Result<(), OAuthError> {
        self.write_matching(server, None, auth)
    }

    fn write_matching(
        &self,
        server: &str,
        previous: Option<&StoredServerAuth>,
        auth: &StoredServerAuth,
    ) -> Result<(), OAuthError> {
        let _guard = Self::lock();
        let mut file = self.load()?;
        if previous.is_some() && previous != file.servers.get(server) {
            return Err(changed_sign_in());
        }
        file.version = 1;
        file.servers.insert(server.to_owned(), auth.clone());
        self.save(&file)
    }

    /// Remove one server entry (sign-out). Returns true when something was
    /// removed. The file is deleted once no entries remain.
    pub fn remove_server(&self, server: &str) -> Result<bool, OAuthError> {
        self.remove_matching(server, None)
    }

    fn remove_matching(
        &self,
        server: &str,
        previous: Option<&StoredServerAuth>,
    ) -> Result<bool, OAuthError> {
        let _guard = Self::lock();
        let mut file = self.load()?;
        if previous.is_some() && previous != file.servers.get(server) {
            return Err(changed_sign_in());
        }
        let removed = file.servers.remove(server).is_some();
        if !removed {
            return Ok(false);
        }
        if file.servers.is_empty() {
            match std::fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Storage,
                        format!("could not remove the OAuth token file: {error}"),
                    ));
                }
            }
            return Ok(true);
        }
        self.save(&file)?;
        Ok(true)
    }

    // Sign-in UI, runtime managers and cleanup can open the same store
    // independently. Hold the guard for file access only, never across HTTP.
    fn lock() -> std::sync::MutexGuard<'static, ()> {
        static STORE_IO: StdMutex<()> = StdMutex::new(());
        STORE_IO.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn load(&self) -> Result<StoreFile, OAuthError> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoreFile::default())
            }
            Err(error) => {
                return Err(OAuthError::new(
                    OAuthErrorKind::Storage,
                    format!(
                        "could not read the OAuth token file `{}`: {error}",
                        self.path.display()
                    ),
                ))
            }
        };
        if text.trim().is_empty() {
            return Ok(StoreFile::default());
        }
        serde_json::from_str::<StoreFile>(&text).map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Storage,
                format!(
                    "the OAuth token file `{}` is not valid JSON: {error}",
                    self.path.display()
                ),
            )
        })
    }

    fn save(&self, file: &StoreFile) -> Result<(), OAuthError> {
        let bytes = serde_json::to_vec_pretty(file).map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Storage,
                format!("could not serialize the OAuth token file: {error}"),
            )
        })?;
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        std::fs::create_dir_all(&parent).map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Storage,
                format!(
                    "could not create the OAuth token directory `{}`: {error}",
                    parent.display()
                ),
            )
        })?;
        let temp = parent.join(format!(
            ".{}.{}.tmp",
            self.path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("mcp-oauth.json"),
            uuid::Uuid::new_v4()
        ));
        let result = write_private_file(&temp, &bytes)
            .and_then(|()| std::fs::rename(&temp, &self.path).map_err(|error| error.to_string()));
        if let Err(error) = result {
            let _ = std::fs::remove_file(&temp);
            return Err(OAuthError::new(
                OAuthErrorKind::Storage,
                format!(
                    "could not write the OAuth token file `{}`: {error}",
                    self.path.display()
                ),
            ));
        }
        Ok(())
    }
}

/// Default token path from the environment (same data dir as `auth.toml`).
pub fn default_store_path() -> Option<PathBuf> {
    crate::config::ConfigPaths::from_env(".")
        .ok()
        .map(|paths| paths.data_dir.join(MCP_OAUTH_FILE_NAME))
}

fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|error| error.to_string())?;
    }
    file.sync_all().map_err(|error| error.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared auth status registry (manager <-> transport)
// ---------------------------------------------------------------------------

/// In-memory auth status per server, shared by the manager and the HTTP
/// transports it creates. Cleared/updated on connect, refresh and 401.
#[derive(Debug, Default)]
pub(crate) struct McpAuthRegistry {
    statuses: StdMutex<BTreeMap<String, McpAuthStatus>>,
}

impl McpAuthRegistry {
    pub(crate) fn set(&self, server: &str, status: McpAuthStatus) {
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(server.to_owned(), status);
    }

    pub(crate) fn get(&self, server: &str) -> Option<McpAuthStatus> {
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(server)
            .cloned()
    }

    pub(crate) fn remove(&self, server: &str) {
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(server);
    }
}

// ---------------------------------------------------------------------------
// Small self-contained crypto/encoding helpers
// ---------------------------------------------------------------------------

const B64URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const B64STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(alphabet[((triple >> 18) & 0x3f) as usize] as char);
        out.push(alphabet[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(alphabet[((triple >> 6) & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(alphabet[(triple & 0x3f) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

fn base64url_no_pad(input: &[u8]) -> String {
    base64_encode(input, B64URL, false)
}

fn base64_standard(input: &[u8]) -> String {
    base64_encode(input, B64STD, true)
}

/// Cryptographically random bytes from two UUID v4 values (122 random bits
/// each; `uuid`'s v4 generator is the approved OS-random source in this crate).
fn random_bytes() -> [u8; 32] {
    let first = uuid::Uuid::new_v4().into_bytes();
    let second = uuid::Uuid::new_v4().into_bytes();
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(&first);
    out[16..].copy_from_slice(&second);
    out
}

/// Generate a PKCE `(verifier, S256 challenge)` pair.
///
/// `verifier` is 43 base64url characters (32 random bytes); `challenge` is
/// `BASE64URL-NOPAD(SHA256(ASCII(verifier)))` per RFC 7636 §4.2.
pub(crate) fn generate_pkce() -> (String, String) {
    let verifier = base64url_no_pad(&random_bytes());
    let challenge = base64url_no_pad(&Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

/// Random `state` value (43 base64url characters).
fn generate_state() -> String {
    base64url_no_pad(&random_bytes())
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn escape_html(text: &str) -> String {
    let bounded: String = text.chars().take(300).collect();
    bounded
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// ---------------------------------------------------------------------------
// URL validation
// ---------------------------------------------------------------------------

pub(super) fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if host == "localhost" || host == "::1" {
        return true;
    }
    if let Ok(address) = host.parse::<std::net::IpAddr>() {
        return address.is_loopback();
    }
    false
}

/// Validate an OAuth endpoint URL: `https` anywhere, plain `http` only for
/// loopback hosts (localhost / 127.0.0.0/8 / ::1) for local development and
/// tests. Rejects credentials in the URL and fragments.
pub(crate) fn validate_endpoint_url(raw: &str, label: &str) -> Result<Url, OAuthError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            format!("{label} is empty"),
        ));
    }
    if trimmed.chars().any(char::is_control) || trimmed.chars().count() > 4096 {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            format!("{label} is not a valid URL"),
        ));
    }
    let url = Url::parse(trimmed).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Discovery,
            format!("{label} is not a valid URL"),
        )
    })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            format!("{label} must not contain credentials"),
        ));
    }
    if url.fragment().is_some() {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            format!("{label} must not contain a fragment"),
        ));
    }
    match url.scheme() {
        "https" => {
            if url.host_str().is_none() {
                return Err(OAuthError::new(
                    OAuthErrorKind::Discovery,
                    format!("{label} has no host"),
                ));
            }
            Ok(url)
        }
        "http" => {
            let host = url.host_str().unwrap_or("");
            if is_loopback_host(host) {
                Ok(url)
            } else {
                Err(OAuthError::new(
                    OAuthErrorKind::Discovery,
                    format!(
                        "{label} must use https (plain http is only allowed for loopback addresses)"
                    ),
                ))
            }
        }
        other => Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            format!("{label} uses unsupported scheme `{other}`; expected https"),
        )),
    }
}

/// Validate the authorization URL before handing it to the browser: `https`
/// for any host, plain `http` only for loopback, never `javascript:`/`file:`.
fn validate_browser_url(raw: &str) -> Result<Url, OAuthError> {
    let url = Url::parse(raw).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Authorization,
            "the authorization server returned an invalid authorization URL",
        )
    })?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(OAuthError::new(
            OAuthErrorKind::Authorization,
            "the authorization URL must not contain credentials",
        ));
    }
    match url.scheme() {
        "https" => {
            if url.host_str().is_some() {
                Ok(url)
            } else {
                Err(OAuthError::new(
                    OAuthErrorKind::Authorization,
                    "the authorization URL has no host",
                ))
            }
        }
        "http" => {
            if is_loopback_host(url.host_str().unwrap_or("")) {
                Ok(url)
            } else {
                Err(OAuthError::new(
                    OAuthErrorKind::Authorization,
                    "the authorization URL must use https (plain http is only allowed for loopback)",
                ))
            }
        }
        other => Err(OAuthError::new(
            OAuthErrorKind::Authorization,
            format!("the authorization URL uses unsupported scheme `{other}`"),
        )),
    }
}

fn normalize_server_url(raw: &str) -> Result<Url, OAuthError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OAuthError::new(
            OAuthErrorKind::Config,
            "the MCP server URL is empty; OAuth needs an http(s) `url`",
        ));
    }
    let mut url = Url::parse(trimmed).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Config,
            "the MCP server URL is not a valid URL",
        )
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(OAuthError::new(
            OAuthErrorKind::Config,
            format!(
                "unsupported MCP server URL scheme `{}`; OAuth needs http or https",
                url.scheme()
            ),
        ));
    }
    if url.host_str().is_none() {
        return Err(OAuthError::new(
            OAuthErrorKind::Config,
            "the MCP server URL has no host",
        ));
    }
    url.set_fragment(None);
    Ok(url)
}

/// Canonical RFC 8707 `resource` indicator for an MCP server URL: scheme,
/// authority and path only (no query string — which may carry a token — and no
/// fragment).
fn canonical_resource(server: &Url) -> String {
    let mut resource = server.clone();
    resource.set_query(None);
    resource.set_fragment(None);
    resource.as_str().trim_end_matches('/').to_owned()
}

fn same_origin(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

// ---------------------------------------------------------------------------
// WWW-Authenticate parsing
// ---------------------------------------------------------------------------

/// Parameters extracted from a `WWW-Authenticate: Bearer …` challenge.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BearerChallenge {
    /// `resource_metadata="…"` URL (RFC 9728).
    pub resource_metadata: Option<String>,
    /// OAuth error code (for example `invalid_token`).
    pub error: Option<String>,
}

/// Parse a `WWW-Authenticate` header value. Tolerant of a missing `Bearer`
/// prefix, quoted or token values, extra parameters and unknown schemes.
pub(crate) fn parse_www_authenticate(header: &str) -> BearerChallenge {
    let mut challenge = BearerChallenge::default();
    let trimmed = header.trim();
    let lower = trimmed.to_ascii_lowercase();
    let params = if let Some(index) = lower.find("bearer") {
        &trimmed[index + "bearer".len()..]
    } else {
        trimmed
    };
    let bytes = params.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        while index < bytes.len()
            && (bytes[index] == b' ' || bytes[index] == b',' || bytes[index] == b'\t')
        {
            index += 1;
        }
        let key_start = index;
        while index < bytes.len()
            && bytes[index] != b'='
            && bytes[index] != b','
            && bytes[index] != b' '
        {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] != b'=' {
            // Skip an unrecognized token until the next comma.
            while index < bytes.len() && bytes[index] != b',' {
                index += 1;
            }
            continue;
        }
        let key = params[key_start..index].trim().to_ascii_lowercase();
        index += 1; // '='
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }
        let value = if index < bytes.len() && bytes[index] == b'"' {
            index += 1;
            let mut out = String::new();
            while index < bytes.len() {
                let byte = bytes[index];
                index += 1;
                if byte == b'\\' && index < bytes.len() {
                    out.push(bytes[index] as char);
                    index += 1;
                } else if byte == b'"' {
                    break;
                } else {
                    out.push(byte as char);
                }
            }
            out
        } else {
            let start = index;
            while index < bytes.len() && bytes[index] != b',' && bytes[index] != b' ' {
                index += 1;
            }
            params[start..index].to_owned()
        };
        match key.as_str() {
            "resource_metadata" if !value.is_empty() => challenge.resource_metadata = Some(value),
            "error" if !value.is_empty() => challenge.error = Some(value),
            _ => {}
        }
    }
    challenge
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Discovery {
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub revocation_endpoint: Option<String>,
    pub issuer: Option<String>,
    response_issuer_required: bool,
    pub resource: String,
    pub scopes_supported: Vec<String>,
    pub token_endpoint_auth_methods_supported: Vec<String>,
}

impl Discovery {
    fn to_stored(&self) -> StoredDiscovery {
        StoredDiscovery {
            authorization_endpoint: self.authorization_endpoint.clone(),
            token_endpoint: self.token_endpoint.clone(),
            registration_endpoint: self.registration_endpoint.clone(),
            revocation_endpoint: self.revocation_endpoint.clone(),
            issuer: self.issuer.clone(),
            resource: Some(self.resource.clone()),
        }
    }
}

fn oauth_http_client(timeout: Duration) -> Result<reqwest::Client, OAuthError> {
    reqwest::Client::builder()
        .user_agent(concat!("opencode-rs/", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Http,
                format!("could not build the OAuth HTTP client: {error}"),
            )
        })
}

async fn read_bounded(response: reqwest::Response, label: &str) -> Result<Vec<u8>, OAuthError> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Http,
                format!("{label} response could not be read: {error}"),
            )
        })?;
        if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(OAuthError::new(
                OAuthErrorKind::Http,
                format!("{label} response exceeded the {MAX_RESPONSE_BYTES}-byte limit"),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Fetch one JSON document. `Ok(None)` for 404/410/400 (`probe = true` only
/// treats 404/410 as absent); non-2xx is a clean error that never echoes the
/// body. Redirects are not followed.
async fn fetch_json(
    http: &reqwest::Client,
    url: &Url,
    label: &str,
    probe: bool,
) -> Result<Option<serde_json::Value>, OAuthError> {
    let response = http
        .get(url.clone())
        .timeout(DISCOVERY_TIMEOUT)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Http,
                format!("could not fetch {label}: {}", error.without_url()),
            )
        })?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND || (probe && status == StatusCode::GONE) {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(OAuthError::new(
            OAuthErrorKind::Http,
            format!("{label} returned HTTP {}", status.as_u16()),
        ));
    }
    let bytes = read_bounded(response, label).await?;
    let value = serde_json::from_slice::<serde_json::Value>(&bytes).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Discovery,
            format!("{label} is not valid JSON"),
        )
    })?;
    Ok(Some(value))
}

fn well_known_resource_candidates(server: &Url) -> Vec<Url> {
    let origin = server.origin().ascii_serialization();
    let path = server.path().trim_end_matches('/');
    let mut raw = Vec::new();
    if !path.is_empty() {
        raw.push(format!(
            "{origin}/.well-known/oauth-protected-resource{path}"
        ));
    }
    raw.push(format!("{origin}/.well-known/oauth-protected-resource"));
    raw.into_iter()
        .filter_map(|candidate| Url::parse(&candidate).ok())
        .collect()
}

fn as_metadata_candidates(issuer: &Url) -> Vec<Url> {
    let origin = issuer.origin().ascii_serialization();
    let path = issuer.path().trim_end_matches('/');
    let mut raw: Vec<String> = Vec::new();
    if !path.is_empty() {
        raw.push(format!(
            "{origin}/.well-known/oauth-authorization-server{path}"
        ));
        raw.push(format!("{origin}/.well-known/openid-configuration{path}"));
        raw.push(format!("{origin}{path}/.well-known/openid-configuration"));
        raw.push(format!("{origin}/.well-known/oauth-authorization-server"));
    } else {
        raw.push(format!("{origin}/.well-known/oauth-authorization-server"));
        raw.push(format!("{origin}/.well-known/openid-configuration"));
    }
    let mut seen = std::collections::BTreeSet::new();
    raw.into_iter()
        .filter(|candidate| seen.insert(candidate.clone()))
        .filter_map(|candidate| Url::parse(&candidate).ok())
        .collect()
}

/// Only a rejected protocol probe permits a second unauthenticated request.
/// In particular a 401 without a metadata hint is still an auth response.
async fn retry_challenge_probe(response: reqwest::Response, modern: bool) -> bool {
    let status = response.status().as_u16();
    let rejected = matches!(status, 400 | 404 | 405 | 406 | 415 | 500);
    if !rejected && status != 200 {
        return false;
    }
    if response.headers().get(CONTENT_TYPE).is_some_and(|v| {
        v.to_str()
            .is_ok_and(|s| s.to_ascii_lowercase().contains("text/event-stream"))
    }) {
        return false;
    }
    let Ok(bytes) = read_bounded(response, "MCP challenge").await else {
        return false;
    };
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return modern && rejected;
    };
    if let Some(code) = payload["error"]["code"].as_i64() {
        // A sessionless HeaderMismatch or UnsupportedProtocolVersion must
        // never cause an Auto registration to downgrade to a legacy probe.
        return if modern {
            matches!(code, -32602..=-32600)
        } else {
            matches!(code, -32601 | -32022)
        };
    }
    modern && rejected && payload.get("jsonrpc").is_none()
}

/// Capture a 401 challenge using the same wire format as the MCP transport.
/// Never carry custom headers, tokens or a session across probes. Both
/// attempts share a single discovery deadline.
async fn probe_resource_challenge(
    http: &reqwest::Client,
    server_url: &Url,
    preference: Option<McpProtocol>,
) -> Option<BearerChallenge> {
    let attempts: &[bool] = match preference {
        Some(McpProtocol::Modern) => &[true],
        Some(McpProtocol::Legacy) => &[false],
        Some(McpProtocol::Auto) => &[true, false],
        None => &[false, true],
    };
    let deadline = tokio::time::Instant::now() + DISCOVERY_TIMEOUT;
    for (index, &sessionless) in attempts.iter().enumerate() {
        let retry = index + 1 < attempts.len();
        let (method, params) = if sessionless {
            ("server/discover", modern::params(serde_json::json!({})))
        } else {
            ("initialize", protocol::initialize_params())
        };
        let message = protocol::request_message(1, method, Some(params));
        let mut headers = HeaderMap::new();
        if sessionless {
            modern::route(&mut headers, &message, method, None).ok()?;
        }
        let remaining = deadline.checked_duration_since(tokio::time::Instant::now())?;
        let timeout = if sessionless && retry {
            remaining / 2
        } else {
            remaining
        };
        let response = http
            .post(server_url.clone())
            .timeout(timeout)
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .headers(headers)
            .body(message.to_string())
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) if retry && sessionless && error.is_timeout() => continue,
            Err(_) => return None,
        };
        if response.status() == StatusCode::UNAUTHORIZED {
            return response
                .headers()
                .get_all(WWW_AUTHENTICATE)
                .iter()
                .filter_map(|value| value.to_str().ok().map(parse_www_authenticate))
                .find(|challenge| challenge.resource_metadata.is_some());
        }
        if !retry || !retry_challenge_probe(response, sessionless).await {
            break;
        }
    }
    None
}

#[derive(Debug, Default, Deserialize)]
struct RawProtectedResource {
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    authorization_servers: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
struct RawAsMetadata {
    #[serde(default)]
    issuer: Option<String>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
    #[serde(default)]
    authorization_endpoint: Option<String>,
    #[serde(default)]
    token_endpoint: Option<String>,
    #[serde(default)]
    registration_endpoint: Option<String>,
    #[serde(default)]
    revocation_endpoint: Option<String>,
    #[serde(default)]
    scopes_supported: Option<Vec<String>>,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

fn configured_metadata_url(config: Option<&McpOAuthConfig>) -> Option<&str> {
    config
        .and_then(|cfg| cfg.auth_server_metadata_url.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Run OAuth discovery for a protected MCP server URL.
///
/// Order: explicit `oauth.auth_server_metadata_url` → `WWW-Authenticate`
/// `resource_metadata` hint (passed in or captured from an unauthenticated
/// probe) → RFC 9728 well-known protected-resource metadata → origin fallback.
/// Then RFC 8414 / OpenID Connect authorization-server metadata. Every
/// endpoint URL is validated (`https`, or `http` only on loopback); responses
/// are bounded and timed out. The `resource` indicator must share the MCP
/// server's origin.
pub(crate) async fn discover(
    server_url: &str,
    config: Option<&McpOAuthConfig>,
    http: &reqwest::Client,
    www_authenticate: Option<&str>,
    preference: Option<McpProtocol>,
) -> Result<Discovery, OAuthError> {
    let server = normalize_server_url(server_url)?;
    let fallback_resource = canonical_resource(&server);

    if let Some(metadata_url) = configured_metadata_url(config) {
        let url = validate_endpoint_url(metadata_url, "oauth.auth_server_metadata_url")?;
        let (_, metadata) = fetch_as_metadata(http, &url).await?;
        return finish_discovery(metadata, Some(fallback_resource), server);
    }

    let mut resource_metadata_urls: Vec<Url> = Vec::new();
    let challenge = match www_authenticate.map(parse_www_authenticate) {
        Some(hint) if hint.resource_metadata.is_some() || hint.error.is_some() => Some(hint),
        _ => probe_resource_challenge(http, &server, preference).await,
    };
    if let Some(challenge) = &challenge {
        if let Some(raw) = challenge.resource_metadata.as_deref() {
            let url = validate_endpoint_url(raw, "WWW-Authenticate resource_metadata")?;
            resource_metadata_urls.push(url);
        }
    }
    for candidate in well_known_resource_candidates(&server) {
        if !resource_metadata_urls.contains(&candidate) {
            resource_metadata_urls.push(candidate);
        }
    }
    let mut resource_document: Option<(Url, RawProtectedResource)> = None;
    let mut last_error: Option<OAuthError> = None;
    for url in &resource_metadata_urls {
        match fetch_json(http, url, "protected resource metadata", true).await {
            Ok(Some(value)) => match serde_json::from_value::<RawProtectedResource>(value) {
                Ok(document) => {
                    resource_document = Some((url.clone(), document));
                    break;
                }
                Err(_) => {
                    last_error = Some(OAuthError::new(
                        OAuthErrorKind::Discovery,
                        "protected resource metadata is malformed",
                    ));
                }
            },
            Ok(None) => {}
            Err(error) => last_error = Some(error),
        }
    }

    let (issuer, issuer_id, resource) = if let Some((source, document)) = resource_document {
        let authorization_servers = document.authorization_servers.unwrap_or_default();
        let Some(first) = authorization_servers
            .iter()
            .find(|value| !value.trim().is_empty())
        else {
            return Err(OAuthError::new(
                OAuthErrorKind::Discovery,
                format!(
                    "protected resource metadata at `{}` names no authorization server",
                    source.origin().ascii_serialization()
                ),
            ));
        };
        let issuer = validate_issuer(first)?;
        let resource = match document
            .resource
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => {
                let canonical = canonical_resource_from_str(raw)?;
                let parsed = Url::parse(&canonical).map_err(|_| {
                    OAuthError::new(
                        OAuthErrorKind::Discovery,
                        "protected resource metadata names an invalid `resource` URL",
                    )
                })?;
                if !same_origin(&parsed, &server) {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Discovery,
                        "protected resource metadata names a resource on a different origin than this MCP server",
                    ));
                }
                canonical
            }
            None => fallback_resource.clone(),
        };
        (issuer, first.clone(), resource)
    } else {
        if let Some(error) = &last_error {
            tracing::debug!(
                target: "opencode_integrations::mcp::oauth",
                "protected resource metadata unavailable: {error}"
            );
        }
        let issuer = Url::parse(&server.origin().ascii_serialization()).map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::Discovery,
                "could not derive an authorization server origin from the MCP server URL",
            )
        })?;
        (
            issuer,
            server.origin().ascii_serialization(),
            fallback_resource,
        )
    };

    let (_, mut metadata) = fetch_as_metadata_for_issuer(http, &issuer).await?;
    // Keep the identifier as advertised, not the normalized URL used for
    // fetching metadata (which e.g. inserts a trailing slash on origins).
    if metadata
        .issuer
        .as_ref()
        .is_some_and(|value| value != &issuer_id)
    {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            "The OAuth metadata issuer does not match the selected authorization server.",
        ));
    }
    metadata.issuer = Some(issuer_id);
    finish_discovery(metadata, Some(resource), server)
}

fn canonical_resource_from_str(raw: &str) -> Result<String, OAuthError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            "protected resource metadata names an invalid `resource` URL",
        ));
    }
    let mut url = Url::parse(trimmed).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Discovery,
            "protected resource metadata names an invalid `resource` URL",
        )
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            "protected resource metadata names a non-http(s) `resource` URL",
        ));
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

async fn fetch_as_metadata_for_issuer(
    http: &reqwest::Client,
    issuer: &Url,
) -> Result<(Url, RawAsMetadata), OAuthError> {
    let mut last_error: Option<OAuthError> = None;
    for candidate in as_metadata_candidates(issuer) {
        match fetch_json(http, &candidate, "authorization server metadata", true).await {
            Ok(Some(value)) => match serde_json::from_value::<RawAsMetadata>(value) {
                Ok(document) => {
                    if document.authorization_endpoint.is_some()
                        && document.token_endpoint.is_some()
                    {
                        return Ok((candidate, document));
                    }
                    last_error = Some(OAuthError::new(
                        OAuthErrorKind::Discovery,
                        format!(
                            "authorization server metadata at `{}` is missing `authorization_endpoint` or `token_endpoint`",
                            candidate.origin().ascii_serialization()
                        ),
                    ));
                }
                Err(_) => {
                    last_error = Some(OAuthError::new(
                        OAuthErrorKind::Discovery,
                        "authorization server metadata is malformed",
                    ));
                }
            },
            Ok(None) => {}
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        OAuthError::new(
            OAuthErrorKind::Discovery,
            format!(
                "no authorization server metadata found for `{}` (tried RFC 8414 and OpenID Connect well-known URLs); set `oauth.auth_server_metadata_url` if the server publishes it elsewhere",
                issuer.origin().ascii_serialization()
            ),
        )
    }))
}

async fn fetch_as_metadata(
    http: &reqwest::Client,
    url: &Url,
) -> Result<(Url, RawAsMetadata), OAuthError> {
    let value = fetch_json(http, url, "authorization server metadata", false)
        .await?
        .ok_or_else(|| {
            OAuthError::new(
                OAuthErrorKind::Discovery,
                "authorization server metadata was not found",
            )
        })?;
    let document: RawAsMetadata = serde_json::from_value(value).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Discovery,
            "authorization server metadata is malformed",
        )
    })?;
    if document.authorization_endpoint.is_none() || document.token_endpoint.is_none() {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            "authorization server metadata is missing `authorization_endpoint` or `token_endpoint`",
        ));
    }
    Ok((url.clone(), document))
}

fn validate_issuer(issuer: &str) -> Result<Url, OAuthError> {
    let url = validate_endpoint_url(issuer, "authorization server issuer")?;
    if issuer.contains(char::is_whitespace) || url.query().is_some() {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            "The OAuth issuer identifier is invalid.",
        ));
    }
    Ok(url)
}

fn finish_discovery(
    raw: RawAsMetadata,
    resource: Option<String>,
    server: Url,
) -> Result<Discovery, OAuthError> {
    let authorization_endpoint = validate_endpoint_url(
        raw.authorization_endpoint.as_deref().unwrap_or(""),
        "authorization_endpoint",
    )?;
    let token_endpoint = validate_endpoint_url(
        raw.token_endpoint.as_deref().unwrap_or(""),
        "token_endpoint",
    )?;
    let registration_endpoint = match raw
        .registration_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => Some(
            validate_endpoint_url(value, "registration_endpoint")?
                .as_str()
                .to_owned(),
        ),
        None => None,
    };
    let revocation_endpoint = match raw
        .revocation_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => Some(
            validate_endpoint_url(value, "revocation_endpoint")?
                .as_str()
                .to_owned(),
        ),
        None => None,
    };
    if let Some(issuer) = &raw.issuer {
        validate_issuer(issuer)?;
    } else if raw.authorization_response_iss_parameter_supported {
        return Err(OAuthError::new(
            OAuthErrorKind::Discovery,
            "The OAuth server requires callback issuer verification but supplied no issuer.",
        ));
    }
    let resource = resource.unwrap_or_else(|| canonical_resource(&server));
    Ok(Discovery {
        authorization_endpoint: authorization_endpoint.as_str().to_owned(),
        token_endpoint: token_endpoint.as_str().to_owned(),
        registration_endpoint,
        revocation_endpoint,
        issuer: raw.issuer,
        response_issuer_required: raw.authorization_response_iss_parameter_supported,
        resource,
        scopes_supported: raw.scopes_supported.unwrap_or_default(),
        token_endpoint_auth_methods_supported: raw
            .token_endpoint_auth_methods_supported
            .unwrap_or_default(),
    })
}

// ---------------------------------------------------------------------------
// Dynamic client registration (RFC 7591) + client auth method selection
// ---------------------------------------------------------------------------

fn choose_secret_auth_method(methods: &[String]) -> &'static str {
    if methods.iter().any(|method| method == "client_secret_post") {
        "client_secret_post"
    } else if methods.iter().any(|method| method == "client_secret_basic") {
        "client_secret_basic"
    } else {
        "client_secret_post"
    }
}

fn client_for_config(
    config: Option<&McpOAuthConfig>,
    methods: &[String],
) -> Option<StoredOAuthClient> {
    let client_id = config
        .and_then(|cfg| cfg.client_id.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let client_secret = config
        .and_then(|cfg| cfg.client_secret.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let token_endpoint_auth_method = if client_secret.is_some() {
        choose_secret_auth_method(methods).to_owned()
    } else {
        "none".to_owned()
    };
    Some(StoredOAuthClient {
        client_id: client_id.to_owned(),
        client_secret,
        redirect_uris: Vec::new(),
        token_endpoint_auth_method: Some(token_endpoint_auth_method),
    })
}

fn choose_auth_method(methods: &[String], has_secret: bool) -> String {
    if has_secret {
        choose_secret_auth_method(methods).to_owned()
    } else {
        "none".to_owned()
    }
}

/// Dynamic client registration (RFC 7591). Requests `authorization_code` +
/// `refresh_token` grants, response type `code`, the loopback redirect URI and
/// the authorization server's preferred token auth method. The returned client
/// secret (if any) is stored only in the `0600` token file.
async fn register_client(
    registration_endpoint: &str,
    redirect_uri: &str,
    scope: Option<&str>,
    discovery: &Discovery,
    http: &reqwest::Client,
) -> Result<StoredOAuthClient, OAuthError> {
    let endpoint = validate_endpoint_url(registration_endpoint, "registration_endpoint")?;
    let methods = &discovery.token_endpoint_auth_methods_supported;
    let requested_method = if methods.is_empty() || methods.iter().any(|method| method == "none") {
        "none"
    } else {
        choose_secret_auth_method(methods)
    };
    let mut payload = serde_json::json!({
        "client_name": "TruongCode",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": requested_method,
    });
    if let Some(scope) = scope.map(str::trim).filter(|value| !value.is_empty()) {
        payload["scope"] = serde_json::Value::String(scope.to_owned());
    }
    let response = http
        .post(endpoint)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/json")
        .body(payload.to_string())
        .send()
        .await
        .map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Registration,
                format!(
                    "dynamic client registration request failed: {}",
                    error.without_url()
                ),
            )
        })?;
    let status = response.status();
    let bytes = read_bounded(response, "client registration").await?;
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    if !status.is_success() {
        return Err(OAuthError::new(
            OAuthErrorKind::Registration,
            format!(
                "dynamic client registration was rejected ({}): {}",
                status.as_u16(),
                registration_error_summary(&body)
            ),
        ));
    }
    let client_id = body
        .get("client_id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            OAuthError::new(
                OAuthErrorKind::Registration,
                "dynamic client registration succeeded but returned no `client_id`",
            )
        })?
        .to_owned();
    let client_secret = body
        .get("client_secret")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let redirect_uris = body
        .get("redirect_uris")
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|| vec![redirect_uri.to_owned()]);
    let method = body
        .get("token_endpoint_auth_method")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            if client_secret.is_some() {
                Some(choose_auth_method(methods, true))
            } else {
                Some("none".to_owned())
            }
        });
    Ok(StoredOAuthClient {
        client_id,
        client_secret,
        redirect_uris,
        token_endpoint_auth_method: method,
    })
}

// Registration and callback errors are public diagnostics. The server can
// echo credentials in either description, the URI or even an unknown code.
// Expose only recognized codes and messages written by the client.
fn registration_error_summary(body: &serde_json::Value) -> &str {
    match body.get("error").and_then(serde_json::Value::as_str) {
        Some(
            value @ ("invalid_redirect_uri"
            | "invalid_client_metadata"
            | "invalid_software_statement"
            | "unapproved_software_statement"
            | "invalid_request"
            | "invalid_client"
            | "unauthorized_client"
            | "invalid_scope"
            | "access_denied"
            | "temporarily_unavailable"
            | "server_error"),
        ) => value,
        _ => "the authorization server returned an error",
    }
}

// ---------------------------------------------------------------------------
// Authorization URL + loopback callback
// ---------------------------------------------------------------------------

fn build_authorization_url(
    discovery: &Discovery,
    client: &StoredOAuthClient,
    redirect_uri: &str,
    scope: Option<&str>,
    state: &str,
    code_challenge: &str,
) -> Result<Url, OAuthError> {
    let mut url = Url::parse(&discovery.authorization_endpoint).map_err(|_| {
        OAuthError::new(
            OAuthErrorKind::Authorization,
            "the authorization endpoint is not a valid URL",
        )
    })?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("response_type", "code");
        pairs.append_pair("client_id", &client.client_id);
        pairs.append_pair("redirect_uri", redirect_uri);
        if let Some(scope) = scope.map(str::trim).filter(|value| !value.is_empty()) {
            pairs.append_pair("scope", scope);
        }
        pairs.append_pair("state", state);
        pairs.append_pair("code_challenge", code_challenge);
        pairs.append_pair("code_challenge_method", "S256");
        if !discovery.resource.is_empty() {
            pairs.append_pair("resource", &discovery.resource);
        }
    }
    validate_browser_url(url.as_str())
}

const CALLBACK_OK_HTML: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>TruongCode</title><style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;background:#1a1c27;color:#ececec;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0}main{max-width:420px;padding:32px;text-align:center}h1{font-size:18px;font-weight:600;margin:0 0 8px}p{font-size:13px;color:#a0a0a0;line-height:1.5;margin:0}</style></head><body><main><h1>Signed in</h1><p>You can close this window and return to TruongCode.</p></main></body></html>";

const CALLBACK_ERROR_HTML: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>TruongCode</title><style>body{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;background:#1a1c27;color:#ececec;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0}main{max-width:420px;padding:32px;text-align:center}h1{font-size:18px;font-weight:600;margin:0 0 8px}p{font-size:13px;color:#a0a0a0;line-height:1.5;margin:0}</style></head><body><main><h1>Sign-in failed</h1><p>{detail}</p><p>You can close this window and try again in TruongCode.</p></main></body></html>";

struct LoopbackListener {
    listener: TcpListener,
    redirect_uri: String,
    path: String,
}

impl LoopbackListener {
    async fn bind(configured: Option<&str>) -> Result<Self, OAuthError> {
        match configured.map(str::trim).filter(|value| !value.is_empty()) {
            Some(raw) => {
                let url = Url::parse(raw).map_err(|_| {
                    OAuthError::new(
                        OAuthErrorKind::Config,
                        "oauth.redirect_uri is not a valid URL; expected `http://127.0.0.1:<port>/callback`",
                    )
                })?;
                if url.scheme() != "http" {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Config,
                        "oauth.redirect_uri must be a loopback `http://127.0.0.1:<port>/…` URL",
                    ));
                }
                if !matches!(url.host_str(), Some("127.0.0.1") | Some("localhost")) {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Config,
                        "oauth.redirect_uri must use 127.0.0.1 or localhost",
                    ));
                }
                if !url.username().is_empty() || url.password().is_some() {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Config,
                        "oauth.redirect_uri must not contain credentials",
                    ));
                }
                if url.query().is_some() || url.fragment().is_some() {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Config,
                        "oauth.redirect_uri must not contain a query string or fragment",
                    ));
                }
                let Some(port) = url.port() else {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Config,
                        "oauth.redirect_uri must include an explicit port",
                    ));
                };
                let path = url.path().to_owned();
                if path.is_empty() || path == "/" {
                    return Err(OAuthError::new(
                        OAuthErrorKind::Config,
                        "oauth.redirect_uri must include a callback path (for example /callback)",
                    ));
                }
                let listener = TcpListener::bind(("127.0.0.1", port))
                    .await
                    .map_err(|error| {
                        OAuthError::new(
                            OAuthErrorKind::Authorization,
                            format!(
                                "could not listen on the configured redirect port {port} ({error}); close the app using it or change oauth.redirect_uri"
                            ),
                        )
                    })?;
                Ok(Self {
                    listener,
                    redirect_uri: raw.to_owned(),
                    path,
                })
            }
            None => {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|error| {
                    OAuthError::new(
                        OAuthErrorKind::Authorization,
                        format!("could not start the OAuth loopback listener: {error}"),
                    )
                })?;
                let port = listener
                    .local_addr()
                    .map_err(|error| {
                        OAuthError::new(
                            OAuthErrorKind::Authorization,
                            format!("could not read the OAuth loopback port: {error}"),
                        )
                    })?
                    .port();
                Ok(Self {
                    listener,
                    redirect_uri: format!("http://127.0.0.1:{port}{DEFAULT_CALLBACK_PATH}"),
                    path: DEFAULT_CALLBACK_PATH.to_owned(),
                })
            }
        }
    }

    /// Wait for the browser callback. Handles unrelated requests (404/405) by
    /// replying briefly and continuing, validates `state`, and returns the
    /// authorization code without echoing it into the HTML page.
    async fn wait_for_code(
        self,
        expected_state: &str,
        issuer: CallbackIssuer<'_>,
        timeout: Duration,
    ) -> Result<String, OAuthError> {
        let future = async {
            loop {
                let (stream, _peer) = self.listener.accept().await.map_err(|error| {
                    OAuthError::new(
                        OAuthErrorKind::Authorization,
                        format!("the OAuth callback listener failed: {error}"),
                    )
                })?;
                match tokio::time::timeout(
                    Duration::from_secs(10),
                    handle_callback_connection(stream, &self.path, expected_state, issuer),
                )
                .await
                {
                    Ok(Ok(Outcome::Code(code))) => return Ok(code),
                    Ok(Ok(Outcome::Ignored)) => continue,
                    Ok(Err(error)) => return Err(error),
                    Err(_) => continue,
                }
            }
        };
        match tokio::time::timeout(timeout, future).await {
            Ok(result) => result,
            Err(_) => Err(OAuthError::new(
                OAuthErrorKind::Timeout,
                format!(
                    "sign-in timed out after {}; the browser callback never arrived. Try again.",
                    describe_duration(timeout)
                ),
            )),
        }
    }
}

fn describe_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    if seconds.is_multiple_of(60) && seconds >= 60 {
        format!(
            "{} minute{}",
            seconds / 60,
            if seconds / 60 == 1 { "" } else { "s" }
        )
    } else {
        format!("{seconds} second{}", if seconds == 1 { "" } else { "s" })
    }
}

enum Outcome {
    Code(String),
    Ignored,
}

async fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) -> Result<(), std::io::Error> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

fn denial_message(code: &str) -> &'static str {
    match code {
        "access_denied" => "The authorization server or user denied the request (access_denied).",
        "invalid_request" => "The server could not process the sign-in request (invalid_request).",
        "unauthorized_client" => {
            "This client cannot request an authorization code (unauthorized_client)."
        }
        "unsupported_response_type" => {
            "The server does not support authorization codes (unsupported_response_type)."
        }
        "invalid_scope" => "Check the requested permissions (invalid_scope).",
        "invalid_target" => "Check the configured resource (invalid_target).",
        "server_error" => "The authorization server had an error (server_error). Try again later.",
        "temporarily_unavailable" => {
            "The authorization server is busy (temporarily_unavailable). Try again later."
        }
        _ => "The authorization server declined the sign-in request.",
    }
}

/// RFC 9207 checks apply to failures too. Work on the decoded form value
/// itself, without normalizing path, case, escaping or port as a URL.
#[derive(Clone, Copy, Default)]
struct CallbackIssuer<'a> {
    expected: Option<&'a str>,
    required: bool,
}

fn callback_code(
    response: &Url,
    expected_state: &str,
    issuer: CallbackIssuer<'_>,
) -> Result<String, OAuthError> {
    // RFC 6749 sections 3.1 and 4.1.2. The state binds both successful and
    // failed responses to this sign-in. Never let the last parameter win.
    let (mut code, mut state, mut error, mut description, mut uri) = (None, None, None, None, None);
    let mut duplicate = false;
    let mut ambiguous_state = false;
    let mut received_issuer = None;
    for (key, value) in response.query_pairs() {
        let field = match key.as_ref() {
            "code" => &mut code,
            "state" => {
                ambiguous_state |= state.is_some();
                &mut state
            }
            "iss" => &mut received_issuer,
            "error" => &mut error,
            "error_description" => &mut description,
            "error_uri" => &mut uri,
            _ => continue,
        };
        duplicate |= field.replace(value).is_some();
    }
    if ambiguous_state || expected_state.is_empty() || state.as_deref() != Some(expected_state) {
        return Err(OAuthError::new(
            OAuthErrorKind::StateMismatch,
            "The OAuth callback state did not match this sign-in. Start sign-in again.",
        ));
    }
    let issuer_matches = match received_issuer.as_deref() {
        Some(value) => !value.is_empty() && Some(value) == issuer.expected,
        None => !issuer.required,
    };
    if !issuer_matches {
        return Err(OAuthError::new(
            OAuthErrorKind::Authorization,
            "The OAuth callback issuer did not match this sign-in. Start sign-in again.",
        ));
    }
    if duplicate
        || (error.is_some() && code.is_some())
        || (error.is_none() && (description.is_some() || uri.is_some()))
        || error
            .as_deref()
            .is_some_and(|value| value.trim().is_empty() || value.chars().any(char::is_control))
    {
        return Err(OAuthError::new(
            OAuthErrorKind::Authorization,
            "The sign-in response was invalid. Start sign-in again.",
        ));
    }
    if let Some(error) = error {
        return Err(OAuthError::new(
            OAuthErrorKind::Denied,
            denial_message(&error),
        ));
    }
    code.filter(|value| {
        !value.trim().is_empty() && value.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
    })
    .map(|value| value.into_owned())
    .ok_or_else(|| {
        OAuthError::new(
            OAuthErrorKind::Authorization,
            "The sign-in response did not include a valid authorization code. Start sign-in again.",
        )
    })
}

async fn handle_callback_connection(
    mut stream: TcpStream,
    expected_path: &str,
    expected_state: &str,
    issuer: CallbackIssuer<'_>,
) -> Result<Outcome, OAuthError> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if buffer.len() >= MAX_CALLBACK_REQUEST_BYTES {
            let _ = respond(
                &mut stream,
                "431 Request Header Fields Too Large",
                "text/plain; charset=utf-8",
                "Request too large.",
            )
            .await;
            return Ok(Outcome::Ignored);
        }
        let available = chunk.len().min(MAX_CALLBACK_REQUEST_BYTES - buffer.len());
        match stream.read(&mut chunk[..available]).await {
            Ok(0) => return Ok(Outcome::Ignored),
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(_) => return Ok(Outcome::Ignored),
        }
    }
    let request_line = buffer.split(|&b| b == b'\n').next().unwrap_or_default();
    let mut parts = std::str::from_utf8(request_line)
        .unwrap_or_default()
        .split_ascii_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    if method != "GET" {
        let _ = respond(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            "Method not allowed.",
        )
        .await;
        return Ok(Outcome::Ignored);
    }
    let parsed = match Url::parse(&format!("http://127.0.0.1{target}")) {
        Ok(url)
            if target.starts_with('/')
                && url.fragment().is_none()
                && matches!(parts.next(), Some("HTTP/1.0" | "HTTP/1.1"))
                && parts.next().is_none() =>
        {
            url
        }
        _ => {
            let _ = respond(
                &mut stream,
                "400 Bad Request",
                "text/plain; charset=utf-8",
                "Bad request.",
            )
            .await;
            return Ok(Outcome::Ignored);
        }
    };
    if parsed.path() != expected_path {
        let _ = respond(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            "Not found.",
        )
        .await;
        return Ok(Outcome::Ignored);
    }
    let code = match callback_code(&parsed, expected_state, issuer) {
        Ok(code) => code,
        Err(error) => {
            let status = match error.kind() {
                OAuthErrorKind::Denied => "200 OK",
                _ => "400 Bad Request",
            };
            let body = CALLBACK_ERROR_HTML.replace("{detail}", &escape_html(error.message()));
            let _ = respond(&mut stream, status, "text/html; charset=utf-8", &body).await;
            return Err(error);
        }
    };
    let _ = respond(
        &mut stream,
        "200 OK",
        "text/html; charset=utf-8",
        CALLBACK_OK_HTML,
    )
    .await;
    Ok(Outcome::Code(code))
}

// ---------------------------------------------------------------------------
// Token endpoint: code exchange + refresh
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

fn validate_token_value(value: &str, label: &str) -> Result<(), OAuthError> {
    if value.is_empty()
        || value.chars().count() > MAX_TOKEN_CHARS
        || value
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(OAuthError::new(
            OAuthErrorKind::Token,
            format!("the authorization server returned an invalid `{label}`"),
        ));
    }
    Ok(())
}

fn tokens_from_response(
    response: TokenResponse,
    previous_refresh: Option<&str>,
    requested_scope: Option<&str>,
    now: i64,
) -> Result<StoredTokens, OAuthError> {
    validate_token_value(&response.access_token, "access_token")?;
    if let Some(refresh) = response.refresh_token.as_deref() {
        validate_token_value(refresh, "refresh_token")?;
    }
    if let Some(token_type) = response.token_type.as_deref() {
        if !token_type.eq_ignore_ascii_case("bearer") {
            return Err(OAuthError::new(
                OAuthErrorKind::Token,
                "the authorization server issued an unsupported token type; only Bearer tokens are supported",
            ));
        }
    }
    let expires_at = response
        .expires_in
        .filter(|seconds| *seconds > 0)
        .map(|seconds| now.saturating_add((seconds.min(10 * 365 * 24 * 60 * 60) as i64) * 1000));
    let refresh_token = response
        .refresh_token
        .filter(|value| !value.is_empty())
        .or_else(|| {
            previous_refresh
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
    let scope = response
        .scope
        .filter(|value| !value.trim().is_empty())
        .or_else(|| requested_scope.map(str::to_owned));
    Ok(StoredTokens {
        access_token: response.access_token,
        refresh_token,
        token_type: Some("Bearer".to_owned()),
        scope,
        expires_at,
    })
}

fn encode_pairs(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn apply_client_auth(
    mut pairs: Vec<(&'static str, String)>,
    client: &StoredOAuthClient,
    headers: &mut HeaderMap,
) -> Result<Vec<(&'static str, String)>, OAuthError> {
    let method =
        client
            .token_endpoint_auth_method
            .as_deref()
            .unwrap_or(if client.client_secret.is_some() {
                "client_secret_post"
            } else {
                "none"
            });
    match method {
        "client_secret_basic" => {
            let secret = client.client_secret.as_deref().ok_or_else(|| {
                OAuthError::new(
                    OAuthErrorKind::Config,
                    "the OAuth client uses client_secret_basic but no client secret is configured",
                )
            })?;
            let encoded = base64_standard(format!("{}:{}", client.client_id, secret).as_bytes());
            let value = HeaderValue::from_str(&format!("Basic {encoded}")).map_err(|_| {
                OAuthError::new(
                    OAuthErrorKind::Config,
                    "the OAuth client credentials contain characters that cannot be sent in a header",
                )
            })?;
            headers.insert(AUTHORIZATION, value);
        }
        "client_secret_post" => {
            pairs.push(("client_id", client.client_id.clone()));
            if let Some(secret) = client.client_secret.as_deref() {
                pairs.push(("client_secret", secret.to_owned()));
            }
        }
        _ => {
            pairs.push(("client_id", client.client_id.clone()));
        }
    }
    Ok(pairs)
}

// Some authorization servers use "code" instead of the standard "error".
// Descriptions can echo a submitted secret, so only show known diagnostics.
fn token_error_code(body: &serde_json::Value) -> Option<&str> {
    ["error", "code"]
        .into_iter()
        .filter_map(|key| body.get(key)?.as_str())
        .map(str::trim)
        .find(|value| !value.is_empty())
}

fn token_error_summary(body: &serde_json::Value) -> &str {
    match token_error_code(body) {
        Some("invalid_grant")
            if body
                .get("error_description")
                .and_then(serde_json::Value::as_str)
                == Some("PKCE verification failed") =>
        {
            "invalid_grant: PKCE verification failed"
        }
        Some(
            value @ ("invalid_client"
            | "unauthorized_client"
            | "invalid_grant"
            | "invalid_request"
            | "unsupported_grant_type"
            | "invalid_scope"
            | "temporarily_unavailable"
            | "server_error"
            | "access_denied"
            | "invalid_target"),
        ) => value,
        _ => "the authorization server returned an error",
    }
}

async fn post_token_request(
    http: &reqwest::Client,
    endpoint: &str,
    client: &StoredOAuthClient,
    pairs: Vec<(&'static str, String)>,
    operation: &str,
) -> Result<TokenResponse, OAuthError> {
    let endpoint_url = validate_endpoint_url(endpoint, "token_endpoint")?;
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let mut pairs = apply_client_auth(pairs, client, &mut headers)?;
    loop {
        let response = http
            .post(endpoint_url.clone())
            .headers(headers.clone())
            .body(encode_pairs(&pairs))
            .send()
            .await
            .map_err(|error| {
                OAuthError::new(
                    OAuthErrorKind::Http,
                    format!("the OAuth token request failed: {}", error.without_url()),
                )
            })?;
        let status = response.status();
        let bytes = read_bounded(response, "token").await?;
        if !status.is_success() {
            let body: serde_json::Value =
                serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
            let code = token_error_code(&body);
            // RFC 6749 §6: omitting scope requests the original grant. Some
            // servers reject the repeated scope. Remove it once, keeping the
            // same endpoint, resource, grant and client authentication.
            if operation == "refresh"
                && status == StatusCode::BAD_REQUEST
                && code == Some("invalid_scope")
                && pairs.iter().any(|(key, _)| *key == "scope")
            {
                pairs.retain(|(key, _)| *key != "scope");
                continue;
            }
            let rejected = status == StatusCode::UNAUTHORIZED
                || (status == StatusCode::BAD_REQUEST
                    && matches!(
                        code,
                        Some("invalid_grant" | "invalid_client" | "unauthorized_client")
                    ));
            let summary = token_error_summary(&body);
            let message = match (operation, rejected) {
                ("refresh", true) => format!("the OAuth token refresh was rejected: {summary}"),
                ("refresh", false) => format!("the OAuth token refresh failed: {summary}"),
                (_, true) => format!("the OAuth token exchange was rejected: {summary}"),
                (_, false) => format!("the OAuth token exchange failed: {summary}"),
            };
            let mut error = OAuthError::new(
                if rejected {
                    OAuthErrorKind::Rejected
                } else {
                    OAuthErrorKind::Token
                },
                message,
            );
            error.client_rejected =
                rejected && matches!(code, Some("invalid_client" | "unauthorized_client"));
            return Err(error);
        }
        let parsed: TokenResponse = serde_json::from_slice(&bytes).map_err(|_| {
            OAuthError::new(
                OAuthErrorKind::Token,
                "the authorization server returned an invalid token response",
            )
        })?;
        return Ok(parsed);
    }
}

/// Outcome of a best-effort RFC 7009 token revocation (T87).
///
/// Never contains a token, authorization code or client secret.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RevocationOutcome {
    /// True when the stored server advertised a `revocation_endpoint` and a request was sent.
    pub attempted: bool,
    /// True when the authorization server accepted the revocation (a 2xx answer).
    pub revoked: bool,
    /// Clean, secret-free detail for logs (never a token or response body).
    pub message: Option<String>,
}

impl RevocationOutcome {
    /// No revocation endpoint was advertised (or there was nothing to revoke): sign-out is
    /// local-only and no request was attempted.
    pub fn local_only() -> Self {
        Self {
            attempted: false,
            revoked: false,
            message: None,
        }
    }
}

/// Best-effort RFC 7009 token revocation for one stored server entry (T87).
///
/// Uses the authorization server's stored `revocation_endpoint` (discovered and persisted during
/// sign-in) and the stored OAuth client authentication method (`none`, `client_secret_post` or
/// `client_secret_basic`, the same method the token endpoint uses). The request is a
/// `application/x-www-form-urlencoded` POST with `token=<refresh_token>` and
/// `token_type_hint=refresh_token`, or the access token with
/// `token_type_hint=access_token` when no refresh token was issued. One attempt under `timeout`,
/// no redirects, no retries. The token, client secret and response body are never logged, echoed
/// or returned: the outcome carries only booleans and a clean message. A missing endpoint,
/// unsafe endpoint URL, network error, timeout or non-2xx answer is reported in the outcome;
/// the caller still deletes local tokens (sign-out must succeed regardless).
pub async fn revoke_stored_tokens(
    server: &str,
    auth: &StoredServerAuth,
    timeout: Duration,
) -> RevocationOutcome {
    let Some(endpoint) = auth
        .discovery
        .as_ref()
        .and_then(|discovery| discovery.revocation_endpoint.as_deref())
    else {
        return RevocationOutcome::local_only();
    };
    let endpoint_url = match validate_endpoint_url(endpoint, "revocation_endpoint") {
        Ok(url) => url,
        Err(_) => {
            return RevocationOutcome {
                attempted: false,
                revoked: false,
                message: Some(format!(
                    "the revocation endpoint for MCP server `{server}` is not a safe URL; skipped"
                )),
            };
        }
    };
    let (token, hint) = match auth
        .tokens
        .refresh_token
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        Some(refresh) => (refresh, "refresh_token"),
        None => (auth.tokens.access_token.as_str(), "access_token"),
    };
    if token.is_empty() {
        return RevocationOutcome {
            attempted: false,
            revoked: false,
            message: Some(format!(
                "no stored token to revoke for MCP server `{server}`"
            )),
        };
    }
    let mut pairs: Vec<(&'static str, String)> = vec![
        ("token", token.to_owned()),
        ("token_type_hint", hint.to_owned()),
    ];
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    if let Some(client) = auth.client.as_ref() {
        match apply_client_auth(pairs, client, &mut headers) {
            Ok(with_auth) => pairs = with_auth,
            Err(error) => {
                return RevocationOutcome {
                    attempted: false,
                    revoked: false,
                    message: Some(format!(
                        "could not authenticate the token revocation request for MCP server `{server}`: {}",
                        error.message()
                    )),
                };
            }
        }
    }
    let encoded = encode_pairs(&pairs);
    let http = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("opencode-rs/", env!("CARGO_PKG_VERSION")))
        .build()
    {
        Ok(client) => client,
        Err(_) => {
            return RevocationOutcome {
                attempted: false,
                revoked: false,
                message: Some(format!(
                    "could not prepare the token revocation request for MCP server `{server}`"
                )),
            };
        }
    };
    let request = http.post(endpoint_url).headers(headers).body(encoded);
    match tokio::time::timeout(timeout, request.send()).await {
        Err(_) => RevocationOutcome {
            attempted: true,
            revoked: false,
            message: Some(format!(
                "the token revocation request for MCP server `{server}` timed out"
            )),
        },
        Ok(Err(error)) => RevocationOutcome {
            attempted: true,
            revoked: false,
            message: Some(format!(
                "the token revocation request for MCP server `{server}` failed: {}",
                error.without_url()
            )),
        },
        Ok(Ok(response)) => {
            let status = response.status();
            // Drain the body so the connection can be reused; never log or return it.
            let _ = response.bytes().await;
            if status.is_success() {
                RevocationOutcome {
                    attempted: true,
                    revoked: true,
                    message: None,
                }
            } else {
                RevocationOutcome {
                    attempted: true,
                    revoked: false,
                    message: Some(format!(
                        "the authorization server answered HTTP {} to the token revocation request for MCP server `{server}`",
                        status.as_u16()
                    )),
                }
            }
        }
    }
}

/// Exchange an authorization code + PKCE verifier for tokens.
async fn exchange_code(
    discovery: &Discovery,
    client: &StoredOAuthClient,
    redirect_uri: &str,
    code: &str,
    code_verifier: &str,
    scope: Option<&str>,
    http: &reqwest::Client,
) -> Result<StoredTokens, OAuthError> {
    let mut pairs: Vec<(&'static str, String)> = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code.to_owned()),
        ("redirect_uri", redirect_uri.to_owned()),
        ("code_verifier", code_verifier.to_owned()),
    ];
    if !discovery.resource.is_empty() {
        pairs.push(("resource", discovery.resource.clone()));
    }
    let response =
        post_token_request(http, &discovery.token_endpoint, client, pairs, "exchange").await?;
    tokens_from_response(response, None, scope, now_millis())
}

/// Use a refresh token to obtain a new access token. The old refresh token is
/// kept when the response omits a replacement (RFC 6749 §6).
async fn refresh_access_token(
    discovery: &Discovery,
    client: &StoredOAuthClient,
    previous: &StoredTokens,
    scope: Option<&str>,
    http: &reqwest::Client,
) -> Result<StoredTokens, OAuthError> {
    let refresh_token = previous
        .refresh_token
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            OAuthError::new(
                OAuthErrorKind::Rejected,
                "there is no refresh token for this sign-in",
            )
        })?;
    let mut pairs: Vec<(&'static str, String)> = vec![
        ("grant_type", "refresh_token".to_owned()),
        ("refresh_token", refresh_token.to_owned()),
    ];
    let effective_scope = previous.scope.as_deref().or(scope);
    if let Some(scope) = effective_scope
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        pairs.push(("scope", scope.to_owned()));
    }
    if !discovery.resource.is_empty() {
        pairs.push(("resource", discovery.resource.clone()));
    }
    let response =
        post_token_request(http, &discovery.token_endpoint, client, pairs, "refresh").await?;
    if let (Some(requested), Some(granted)) = (effective_scope, response.scope.as_deref()) {
        let allowed: std::collections::HashSet<_> = requested.split_ascii_whitespace().collect();
        if granted
            .split_ascii_whitespace()
            .any(|scope| !allowed.contains(scope))
        {
            return Err(OAuthError::new(
                OAuthErrorKind::Token,
                "The OAuth refresh returned permissions outside the requested scope.",
            ));
        }
    }
    tokens_from_response(response, Some(refresh_token), effective_scope, now_millis())
}

// ---------------------------------------------------------------------------
// Runtime bearer-token provider (shared by the HTTP transport)
// ---------------------------------------------------------------------------

fn changed_sign_in() -> OAuthError {
    OAuthError::new(
        OAuthErrorKind::Authorization,
        "The MCP sign-in changed during the request. Reconnect to use the current sign-in.",
    )
}

fn sign_in_required_message(server: &str) -> String {
    format!(
        "MCP server `{server}` requires OAuth sign-in. Open Settings → MCP servers in TruongCode Desktop and choose Sign in."
    )
}

fn sign_in_expired_message(server: &str) -> String {
    format!(
        "The OAuth sign-in for MCP server `{server}` expired or was revoked. Open Settings → MCP servers and choose Sign in again."
    )
}

fn refresh_failed_message(server: &str, error: &OAuthError) -> String {
    if error.is_rejected() {
        format!(
            "The OAuth sign-in for MCP server `{server}` was rejected by the authorization server ({}). Sign in again from Settings → MCP servers.",
            error.message()
        )
    } else {
        format!(
            "Could not refresh the OAuth sign-in for MCP server `{server}`: {}. Check the connection and try again, or sign in again from Settings → MCP servers.",
            error.message()
        )
    }
}

/// Per-transport OAuth state: reads the token file, adds bearer tokens, and
/// refreshes once on `401`. Shared by the Streamable HTTP transport.
pub(crate) struct HttpOAuth {
    server: String,
    server_url: String,
    config: Option<McpOAuthConfig>,
    protocol: Option<McpProtocol>,
    store: OAuthTokenStore,
    registry: Arc<McpAuthRegistry>,
    refresh_lock: Arc<tokio::sync::Mutex<()>>,
    // Avoid retrying a refused proactive refresh on every list/call.
    refused_early_expiry: std::sync::atomic::AtomicI64,
    http: reqwest::Client,
}

impl HttpOAuth {
    pub(crate) fn new(
        server: &str,
        server_url: &str,
        config: Option<McpOAuthConfig>,
        store: OAuthTokenStore,
        registry: Arc<McpAuthRegistry>,
        refresh_lock: Arc<tokio::sync::Mutex<()>>,
    ) -> Result<Self, OAuthError> {
        let normalized = normalize_server_url(server_url)?;
        let http = oauth_http_client(TOKEN_TIMEOUT)?;
        Ok(Self {
            server: server.to_owned(),
            server_url: normalized.as_str().to_owned(),
            config,
            protocol: None,
            store,
            registry,
            refresh_lock,
            refused_early_expiry: std::sync::atomic::AtomicI64::new(0),
            http,
        })
    }

    pub(crate) fn with_protocol(mut self, protocol: Option<McpProtocol>) -> Self {
        self.protocol = protocol;
        self
    }

    /// Mark the server `needs_auth` (for example after a refreshed token was
    /// rejected again).
    pub(crate) fn mark_needs_auth(&self, message: &str) {
        self.registry
            .set(&self.server, McpAuthStatus::needs_auth(message.to_owned()));
    }

    fn current_access_usable(&self, tokens: &StoredTokens, now: i64) -> bool {
        !tokens.is_expiring(now)
            || tokens.expires_at.is_some_and(|expiry| {
                expiry > now
                    && (tokens.refresh_token.as_deref().is_none_or(str::is_empty)
                        || self
                            .refused_early_expiry
                            .load(std::sync::atomic::Ordering::Relaxed)
                            == expiry)
            })
    }

    /// Token to send on the next request. `None` = nothing stored yet (probe
    /// unauthenticated). Refreshes ahead of expiry when a refresh token exists;
    /// a failed refresh marks the server `needs_auth` and returns an error.
    pub(crate) async fn access_token(&self) -> Result<Option<String>, OAuthError> {
        let now = now_millis();
        let stored = match self.store.read_server(&self.server) {
            Ok(value) => value,
            Err(error) => {
                let message = format!(
                    "Could not read the OAuth token store for MCP server `{}`: {}",
                    self.server,
                    error.message()
                );
                self.registry
                    .set(&self.server, McpAuthStatus::needs_auth(message.clone()));
                return Err(OAuthError::new(OAuthErrorKind::Storage, message));
            }
        };
        let Some(auth) = stored.filter(|auth| auth.matches_url(&self.server_url)) else {
            return Ok(None);
        };
        if self.current_access_usable(&auth.tokens, now) {
            return Ok(Some(auth.tokens.access_token.clone()));
        }
        let has_refresh = auth
            .tokens
            .refresh_token
            .as_deref()
            .is_some_and(|token| !token.is_empty());
        if !has_refresh {
            let message = sign_in_expired_message(&self.server);
            self.registry
                .set(&self.server, McpAuthStatus::needs_auth(message.clone()));
            return Err(OAuthError::new(OAuthErrorKind::Authorization, message));
        }
        let _guard = self.refresh_lock.lock().await;
        let now = now_millis();
        let Some(mut auth) = self
            .store
            .read_server(&self.server)
            .ok()
            .flatten()
            .filter(|auth| auth.matches_url(&self.server_url))
        else {
            // Signed out while waiting for the lock: probe unauthenticated.
            return Ok(None);
        };
        if self.current_access_usable(&auth.tokens, now) {
            return Ok(Some(auth.tokens.access_token.clone()));
        }
        self.refresh_locked(&mut auth, None, false).await?;
        Ok(Some(auth.tokens.access_token.clone()))
    }

    /// Called after a `401` for a request that presented `presented`: reuse a
    /// token another request just refreshed, else refresh with the stored
    /// refresh token. Returns the replacement access token. Failures mark the
    /// server `needs_auth` (and a rejected grant deletes the stored entry).
    pub(crate) async fn refresh_after_unauthorized(
        &self,
        presented: Option<&str>,
        www_authenticate: Option<&str>,
    ) -> Result<String, OAuthError> {
        let _guard = self.refresh_lock.lock().await;
        let now = now_millis();
        let stored = self
            .store
            .read_server(&self.server)
            .ok()
            .flatten()
            .filter(|auth| auth.matches_url(&self.server_url));
        let Some(mut auth) = stored else {
            let message = sign_in_required_message(&self.server);
            self.registry
                .set(&self.server, McpAuthStatus::needs_auth(message.clone()));
            return Err(OAuthError::new(OAuthErrorKind::Authorization, message));
        };
        if let Some(presented) = presented {
            if auth.tokens.access_token != presented && !auth.tokens.is_expiring(now) {
                // Another request already refreshed; use the newer token.
                self.registry.set(&self.server, McpAuthStatus::authorized());
                return Ok(auth.tokens.access_token.clone());
            }
        }
        let has_refresh = auth
            .tokens
            .refresh_token
            .as_deref()
            .is_some_and(|token| !token.is_empty());
        if !has_refresh {
            self.store.remove_matching(&self.server, Some(&auth))?;
            let message = sign_in_expired_message(&self.server);
            self.registry
                .set(&self.server, McpAuthStatus::needs_auth(message.clone()));
            return Err(OAuthError::new(OAuthErrorKind::Authorization, message));
        }
        // Discovery parses the challenge once. Passing just the URL here
        // would discard the hint and cause an extra unauthenticated POST.
        self.refresh_locked(&mut auth, www_authenticate, true)
            .await?;
        Ok(auth.tokens.access_token.clone())
    }

    /// Older entries may lack the endpoints established at sign-in. A fresh
    /// challenge cannot authorize sending an existing refresh token to a new
    /// origin. A delegated token host requires trusted configuration or a
    /// new interactive sign-in, which saves the verified endpoints.
    fn check_rediscovered_target(
        &self,
        auth: &StoredServerAuth,
        discovery: Discovery,
    ) -> Result<Discovery, OAuthError> {
        let server = normalize_server_url(&self.server_url)?;
        let expected = auth
            .resource
            .as_deref()
            .map(canonical_resource_from_str)
            .transpose()?
            .unwrap_or_else(|| canonical_resource(&server));
        let token = validate_endpoint_url(&discovery.token_endpoint, "token_endpoint")?;
        if discovery.resource != expected
            || (configured_metadata_url(self.config.as_ref()).is_none()
                && !same_origin(&server, &token))
        {
            return Err(OAuthError::new(
                OAuthErrorKind::Discovery,
                "The OAuth resource or token server could not be verified. Sign in again.",
            ));
        }
        Ok(discovery)
    }

    /// Refresh under the caller-held lock, persist, and update the registry.
    async fn refresh_locked(
        &self,
        auth: &mut StoredServerAuth,
        www_authenticate: Option<&str>,
        unauthorized: bool,
    ) -> Result<(), OAuthError> {
        let discovery = match auth.discovery.as_ref() {
            Some(stored) => {
                let fallback_resource = normalize_server_url(&self.server_url)
                    .map(|url| canonical_resource(&url))
                    .unwrap_or_default();
                Discovery {
                    authorization_endpoint: stored.authorization_endpoint.clone(),
                    token_endpoint: stored.token_endpoint.clone(),
                    registration_endpoint: stored.registration_endpoint.clone(),
                    revocation_endpoint: stored.revocation_endpoint.clone(),
                    issuer: stored.issuer.clone(),
                    // Refresh has no browser response to validate.
                    response_issuer_required: false,
                    resource: stored.resource.clone().unwrap_or(fallback_resource),
                    scopes_supported: Vec::new(),
                    token_endpoint_auth_methods_supported: Vec::new(),
                }
            }
            None => discover(
                &self.server_url,
                self.config.as_ref(),
                &self.http,
                www_authenticate,
                self.protocol,
            )
            .await
            .and_then(|target| self.check_rediscovered_target(auth, target))
            .inspect_err(|error| {
                let message = refresh_failed_message(&self.server, error);
                self.registry
                    .set(&self.server, McpAuthStatus::needs_auth(message));
            })?,
        };
        let client = match client_for_config(
            self.config.as_ref(),
            &discovery.token_endpoint_auth_methods_supported,
        ) {
            Some(client) => client,
            None => match auth.client.clone() {
                Some(client) => client,
                None => {
                    let message = format!(
                        "No OAuth client is registered for MCP server `{}`. Sign in again from Settings → MCP servers.",
                        self.server
                    );
                    self.registry
                        .set(&self.server, McpAuthStatus::needs_auth(message.clone()));
                    return Err(OAuthError::new(OAuthErrorKind::Rejected, message));
                }
            },
        };
        let scope = auth
            .tokens
            .scope
            .clone()
            .or_else(|| self.config.as_ref().and_then(|cfg| cfg.scope.clone()));
        let refreshed = refresh_access_token(
            &discovery,
            &client,
            &auth.tokens,
            scope.as_deref(),
            &self.http,
        )
        .await;
        match refreshed {
            Ok(tokens) => {
                let previous = auth.clone();
                auth.tokens = tokens;
                auth.client = Some(client);
                auth.discovery = Some(discovery.to_stored());
                auth.resource = Some(discovery.resource.clone());
                auth.updated_at = now_millis();
                if let Err(error) = self
                    .store
                    .write_matching(&self.server, Some(&previous), auth)
                {
                    if error.kind() == OAuthErrorKind::Authorization {
                        return Err(error);
                    }
                    let message = format!(
                        "Could not save the refreshed OAuth token for MCP server `{}`: {}",
                        self.server,
                        error.message()
                    );
                    self.registry
                        .set(&self.server, McpAuthStatus::needs_auth(message.clone()));
                    return Err(OAuthError::new(OAuthErrorKind::Storage, message));
                }
                self.registry.set(&self.server, McpAuthStatus::authorized());
                Ok(())
            }
            Err(error) => {
                if error.is_rejected() {
                    // A failed early refresh is not a refusal of the current
                    // access token. A real 401 or expiry bypasses this grace.
                    if !unauthorized {
                        if let Some(expiry) = auth
                            .tokens
                            .expires_at
                            .filter(|expiry| *expiry > now_millis())
                        {
                            if error.client_rejected
                                && auth.client.as_ref() == Some(&client)
                                && !client.redirect_uris.is_empty()
                            {
                                // Keep the still-valid access token, but never
                                // reuse a rejected DCR id or its refresh grant
                                // on reconnect. A new interactive login owns
                                // registration. Do not overwrite a newer login.
                                let mut remaining = auth.clone();
                                remaining.client = None;
                                remaining.tokens.refresh_token = None;
                                self.store
                                    .write_matching(&self.server, Some(auth), &remaining)?;
                                *auth = remaining;
                            } else if self.store.read_server(&self.server)?.as_ref() != Some(auth) {
                                return Err(changed_sign_in());
                            }
                            self.refused_early_expiry
                                .store(expiry, std::sync::atomic::Ordering::Relaxed);
                            self.registry.set(&self.server, McpAuthStatus::authorized());
                            return Ok(());
                        }
                    }
                    self.store.remove_matching(&self.server, Some(auth))?;
                }
                let message = refresh_failed_message(&self.server, &error);
                self.registry
                    .set(&self.server, McpAuthStatus::needs_auth(message.clone()));
                // Return the clean, user-facing message (never a raw token-endpoint
                // body or token value); the caller surfaces it in the outcome/status.
                Err(OAuthError::new(error.kind(), message))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Interactive flow (desktop sign-in)
// ---------------------------------------------------------------------------

/// Injectable browser opener: receives the validated authorization URL and
/// must launch the system browser (or, in tests, capture it). Returning `Err`
/// aborts the sign-in cleanly.
pub type OAuthBrowserOpener = Arc<dyn Fn(&str) -> Result<(), OAuthError> + Send + Sync>;

/// Open a URL in the system browser: `open` on macOS, `xdg-open` on Linux,
/// `cmd /C start "" <url>` on Windows. Only validated `http(s)` URLs are ever
/// passed here; the child is reaped on a helper thread.
pub fn system_browser_opener() -> OAuthBrowserOpener {
    Arc::new(|url: &str| {
        let validated = validate_browser_url(url)?;
        let target = validated.as_str();
        let mut command = if cfg!(target_os = "macos") {
            let mut command = Command::new("open");
            command.arg(target);
            command
        } else if cfg!(target_os = "windows") {
            let mut command = Command::new("cmd");
            command.args(["/C", "start", "", target]);
            command
        } else {
            let mut command = Command::new("xdg-open");
            command.arg(target);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Browser,
                format!("Could not open the system browser for OAuth sign-in: {error}"),
            )
        })?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    })
}

/// One interactive OAuth sign-in for a remote MCP server.
///
/// Used by the desktop sign-in (T67) and the CLI `mcp auth` command (T93); the
/// TUI never constructs this type. Bind the loopback listener, discover,
/// register (DCR) or reuse/reconfigure the client, build the PKCE S256
/// authorization URL, hand it to the injected opener, wait for the validated
/// callback (5-minute default timeout), exchange the code, and return the
/// tokens to store. `run` does **not** persist; the caller writes the entry
/// (the desktop app checks a generation counter so a sign-out racing the flow
/// wins; the CLI writes it on success and Ctrl-C/timeout drop the flow without
/// storing anything). [`McpOAuthFlow::run_and_store`] writes the `0600` token
/// file directly (tests/CLI-style callers).
pub struct McpOAuthFlow {
    server: String,
    server_url: String,
    config: Option<McpOAuthConfig>,
    protocol: Option<McpProtocol>,
    store: OAuthTokenStore,
    opener: OAuthBrowserOpener,
    timeout: Duration,
}

impl McpOAuthFlow {
    /// Build a flow for `server` (`server_url` is the configured HTTP endpoint).
    pub fn new(
        server: impl Into<String>,
        server_url: impl Into<String>,
        config: Option<McpOAuthConfig>,
        store: OAuthTokenStore,
    ) -> Self {
        Self {
            server: server.into(),
            server_url: server_url.into(),
            config,
            protocol: None,
            store,
            opener: system_browser_opener(),
            timeout: DEFAULT_OAUTH_TIMEOUT,
        }
    }

    /// Use the trusted MCP registration's protocol for the 401 probe.
    /// Existing unversioned registrations continue to try initialize first.
    pub fn with_protocol(mut self, protocol: Option<McpProtocol>) -> Self {
        self.protocol = protocol;
        self
    }

    /// Replace the browser opener (tests, embedders).
    pub fn with_opener(mut self, opener: OAuthBrowserOpener) -> Self {
        self.opener = opener;
        self
    }

    /// Override the callback timeout (default 5 minutes).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Run the full sign-in and return the credentials; does not persist them.
    pub async fn run(self) -> Result<StoredServerAuth, OAuthError> {
        let server_label = self.server.trim();
        if server_label.is_empty() {
            return Err(OAuthError::new(
                OAuthErrorKind::Config,
                "the MCP server name is empty",
            ));
        }
        let server = normalize_server_url(&self.server_url)?;
        let server_url = server.as_str().to_owned();
        let http = oauth_http_client(TOKEN_TIMEOUT)?;

        // Bind the loopback listener first so the redirect URI (and port) is
        // known before dynamic client registration.
        let listener = LoopbackListener::bind(
            self.config
                .as_ref()
                .and_then(|cfg| cfg.redirect_uri.as_deref()),
        )
        .await?;
        let redirect_uri = listener.redirect_uri.clone();

        let stored = self
            .store
            .read_server(server_label)
            .ok()
            .flatten()
            .filter(|auth| auth.matches_url(&server_url));
        let discovery = discover(
            &server_url,
            self.config.as_ref(),
            &http,
            None,
            self.protocol,
        )
        .await?;
        let configured_client = client_for_config(
            self.config.as_ref(),
            &discovery.token_endpoint_auth_methods_supported,
        );
        let client = match configured_client {
            Some(client) => client,
            None => {
                let reusable = stored
                    .as_ref()
                    .and_then(|auth| auth.registered_client(&discovery, &redirect_uri))
                    .cloned();
                match reusable {
                    Some(client) => client,
                    None => {
                        let endpoint = discovery.registration_endpoint.clone().ok_or_else(|| {
                            OAuthError::new(
                                OAuthErrorKind::Registration,
                                format!(
                                    "The authorization server for MCP server `{server_label}` does not advertise dynamic client registration. Add `client_id` (and `client_secret` if required) under `[mcp.servers.{server_label}.oauth]` in the global config, then try again."
                                ),
                            )
                        })?;
                        register_client(
                            &endpoint,
                            &redirect_uri,
                            self.config.as_ref().and_then(|cfg| cfg.scope.as_deref()),
                            &discovery,
                            &http,
                        )
                        .await?
                    }
                }
            }
        };
        let scope = self
            .config
            .as_ref()
            .and_then(|cfg| cfg.scope.as_deref())
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let (verifier, challenge) = generate_pkce();
        let state = generate_state();
        let authorization_url = build_authorization_url(
            &discovery,
            &client,
            &redirect_uri,
            scope,
            &state,
            &challenge,
        )?;
        (self.opener)(authorization_url.as_str()).map_err(|error| {
            OAuthError::new(
                OAuthErrorKind::Browser,
                if error.message().is_empty() {
                    "Could not open the system browser for OAuth sign-in.".to_owned()
                } else {
                    error.message().to_owned()
                },
            )
        })?;
        let issuer = CallbackIssuer {
            expected: discovery.issuer.as_deref(),
            required: discovery.response_issuer_required,
        };
        let code = listener.wait_for_code(&state, issuer, self.timeout).await?;
        let tokens = exchange_code(
            &discovery,
            &client,
            &redirect_uri,
            &code,
            &verifier,
            scope,
            &http,
        )
        .await?;
        Ok(StoredServerAuth {
            server_url: server_url.clone(),
            resource: Some(discovery.resource.clone()),
            tokens,
            client: Some(client),
            discovery: Some(discovery.to_stored()),
            updated_at: now_millis(),
        })
    }

    /// Run the sign-in and persist the `0600` token file. Returns the
    /// `authorized` status on success.
    pub async fn run_and_store(self) -> Result<McpAuthStatus, OAuthError> {
        let server = self.server.trim().to_owned();
        let store = self.store.clone();
        let auth = self.run().await?;
        store.write_server(&server, &auth)?;
        Ok(McpAuthStatus::authorized())
    }
}

/// True when a stored credential for `server` matches `server_url` and is not
/// expired (used to report `authorized` for a server that is not connected).
pub fn stored_authorized(store: &OAuthTokenStore, server: &str, server_url: &str) -> bool {
    let Ok(Some(auth)) = store.read_server(server) else {
        return false;
    };
    let Ok(url) = normalize_server_url(server_url) else {
        return false;
    };
    auth.matches_url(url.as_str()) && !auth.tokens.is_expiring(now_millis())
}

#[cfg(test)]
mod tests;
