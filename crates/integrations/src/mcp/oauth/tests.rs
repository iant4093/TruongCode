//! Deterministic loopback tests for MCP OAuth (T67).
//!
//! One raw `tokio::net::TcpListener` mock plays both roles:
//!
//! * an **OAuth 2.1 authorization server** — RFC 9728 protected-resource
//!   metadata, RFC 8414 / OpenID Connect authorization-server metadata,
//!   RFC 7591 dynamic client registration, `/authorize` (validates the client,
//!   redirect URI, `state`, PKCE S256 challenge and resource and answers a 302
//!   back to the loopback callback), `/token` (verifies `code_verifier` and
//!   client authentication, issues access/refresh tokens, rotates on refresh),
//!   and
//! * a **protected Streamable HTTP MCP server** — `401` + `WWW-Authenticate`
//!   without a valid bearer token, `initialize`, `tools/list`, `tools/call`
//!   (echo), session expiry (404) and token invalidation to force a mid-session
//!   `401` → refresh → retry.
//!
//! The browser is simulated by an injected opener: it captures the
//! authorization URL, performs the `/authorize` GET, follows the redirect to
//! the loopback callback (`http://127.0.0.1:<port>/callback`) and records the
//! callback's HTML/status. No real browser is spawned and nothing leaves
//! `127.0.0.1`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::event::EventBus;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use super::*;
use crate::mcp::{oauth_setting_from_value, McpManager, McpOAuthSetting, McpServerConfig};

// ---------------------------------------------------------------------------
// Loopback mock: OAuth authorization server + protected MCP endpoint
// ---------------------------------------------------------------------------

const MCP_PATH: &str = "/mcp";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MetadataStyle {
    Both,
    OpenIdOnly,
    None,
}

#[derive(Debug, Clone)]
struct MockClient {
    secret: Option<String>,
}

#[derive(Debug, Clone)]
struct MockCode {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scope: Option<String>,
    resource: Option<String>,
}

struct MockStateInner {
    base: String,
    clients: HashMap<String, MockClient>,
    codes: HashMap<String, MockCode>,
    access: HashSet<String>,
    refresh: HashMap<String, String>,
    next: u64,
    // behaviour toggles
    require_auth: bool,
    reject_probe: Option<(&'static str, i64)>,
    challenge_with_resource_metadata: Option<String>,
    standard_resource_metadata: bool,
    custom_resource_metadata: bool,
    protected_resource_override: Option<String>,
    metadata_style: MetadataStyle,
    metadata_token_endpoint_override: Option<String>,
    dcr_enabled: bool,
    dcr_requires_secret: bool,
    fail_registration: bool,
    deny_authorize: bool,
    issue_refresh: bool,
    expires_in: Option<u64>,
    reject_refresh: bool,
    refresh_failures: std::collections::VecDeque<Value>,
    granted_refresh_scope: Option<String>,
    delete_authorization: Option<String>,
    refresh_server_error: bool,
    token_auth_methods: Vec<String>,
    expire_session_once: bool,
    sessions: HashSet<String>,
    // counters / last requests
    metadata_issuer: Option<String>,
    require_callback_issuer: bool,
    callback_issuer: Option<String>,
    registration_requests: u64,
    authorize_requests: u64,
    token_requests: u64,
    exchange_requests: u64,
    refresh_requests: u64,
    mcp_requests: u64,
    mcp_tool_calls: u64,
    mcp_unauthorized: u64,
    probes: Vec<(Value, BTreeMap<String, String>)>,
    metadata_headers: Vec<BTreeMap<String, String>>,
    custom_metadata_hits: u64,
    last_authorize_query: BTreeMap<String, String>,
    last_token_form: BTreeMap<String, String>,
    last_token_auth: Option<String>,
    last_mcp_authorization: Option<String>,
    token_scopes: Vec<String>,
}

impl MockStateInner {
    fn new(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            clients: HashMap::new(),
            codes: HashMap::new(),
            access: HashSet::new(),
            refresh: HashMap::new(),
            next: 1,
            require_auth: true,
            reject_probe: None,
            challenge_with_resource_metadata: Some(format!("{base}/custom/resource-metadata")),
            standard_resource_metadata: true,
            custom_resource_metadata: true,
            protected_resource_override: None,
            metadata_style: MetadataStyle::Both,
            metadata_token_endpoint_override: None,
            dcr_enabled: true,
            dcr_requires_secret: false,
            fail_registration: false,
            deny_authorize: false,
            issue_refresh: true,
            expires_in: Some(3600),
            reject_refresh: false,
            refresh_failures: Default::default(),
            granted_refresh_scope: None,
            delete_authorization: None,
            refresh_server_error: false,
            token_auth_methods: vec![
                "none".to_owned(),
                "client_secret_post".to_owned(),
                "client_secret_basic".to_owned(),
            ],
            expire_session_once: false,
            sessions: HashSet::new(),
            metadata_issuer: None,
            require_callback_issuer: false,
            callback_issuer: None,
            registration_requests: 0,
            authorize_requests: 0,
            token_requests: 0,
            exchange_requests: 0,
            refresh_requests: 0,
            mcp_requests: 0,
            mcp_tool_calls: 0,
            mcp_unauthorized: 0,
            probes: Vec::new(),
            metadata_headers: Vec::new(),
            custom_metadata_hits: 0,
            last_authorize_query: BTreeMap::new(),
            last_token_form: BTreeMap::new(),
            last_token_auth: None,
            last_mcp_authorization: None,
            token_scopes: Vec::new(),
        }
    }

    fn new_id(&mut self, prefix: &str) -> String {
        let id = format!("{prefix}-{}", self.next);
        self.next += 1;
        id
    }

    fn protected_metadata(&self) -> Value {
        json!({
            "resource": self.protected_resource_override.clone().unwrap_or_else(|| format!("{}{MCP_PATH}", self.base)),
            "authorization_servers": [self.base],
            "scopes_supported": ["mcp:tools"],
            "bearer_methods_supported": ["header"],
        })
    }

    fn as_metadata(&self) -> Value {
        let token_endpoint = self
            .metadata_token_endpoint_override
            .clone()
            .unwrap_or_else(|| format!("{}/token", self.base));
        let mut metadata = json!({
            "issuer": self.metadata_issuer.as_ref().unwrap_or(&self.base),
            "authorization_endpoint": format!("{}/authorize", self.base),
            "token_endpoint": token_endpoint,
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": self.token_auth_methods.clone(),
            "scopes_supported": ["mcp:tools"],
        });
        if self.require_callback_issuer {
            metadata["authorization_response_iss_parameter_supported"] = json!(true);
        }
        if self.dcr_enabled {
            metadata["registration_endpoint"] = Value::String(format!("{}/register", self.base));
        }
        metadata
    }

    fn add_client(&mut self, client_id: &str, secret: Option<&str>) {
        self.clients.insert(
            client_id.to_owned(),
            MockClient {
                secret: secret.map(str::to_owned),
            },
        );
    }

    /// Mark every currently issued access token invalid (forces a 401).
    fn invalidate_access_tokens(&mut self) {
        self.access.clear();
    }
}

struct MockServer {
    base: String,
    state: Arc<Mutex<MockStateInner>>,
    handle: JoinHandle<()>,
}

impl MockServer {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock");
        let port = listener.local_addr().expect("mock addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let state = Arc::new(Mutex::new(MockStateInner::new(&base)));
        let accept_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&accept_state);
                tokio::spawn(async move {
                    let _ = handle_mock_connection(stream, state).await;
                });
            }
        });
        Self {
            base,
            state,
            handle,
        }
    }

    fn mcp_url(&self) -> String {
        format!("{}{MCP_PATH}", self.base)
    }

    fn with<R>(&self, f: impl FnOnce(&mut MockStateInner) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard)
    }

    /// Config for this mock: OAuth auto-detection (`oauth = None`).
    fn config(&self, name: &str) -> McpServerConfig {
        McpServerConfig::streamable_http(name, self.mcp_url())
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

struct MockRequest {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

async fn read_request(stream: &mut TcpStream) -> Option<MockRequest> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(index) = find_subslice(&buffer, b"\r\n\r\n") {
            break index;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > 4 * 1024 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
        if body.len() > 4 * 1024 * 1024 {
            return None;
        }
    }
    body.truncate(content_length);
    Some(MockRequest {
        method,
        target,
        headers,
        body,
    })
}

async fn write_mock_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, String)],
    body: &[u8],
) {
    let mut out = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

fn parse_query_pairs(target: &str) -> (String, BTreeMap<String, String>) {
    let mut path = target.to_owned();
    let mut query = BTreeMap::new();
    if let Some((left, right)) = target.split_once('?') {
        path = left.to_owned();
        for pair in right.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            query.insert(percent_decode(key), percent_decode(value));
        }
    }
    (path, query)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_form(body: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(body);
    let mut form = BTreeMap::new();
    for pair in text.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        form.insert(percent_decode(key), percent_decode(value));
    }
    form
}

fn decode_standard_base64(input: &str) -> Option<Vec<u8>> {
    fn value_of(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|byte| *byte != b'=' && !byte.is_ascii_whitespace())
        .collect();
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0u32;
    for byte in bytes {
        let value = value_of(byte)? as u32;
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

/// Extract the client credentials from a token request: `Authorization: Basic`
/// or the form's `client_id` / `client_secret`.
fn token_client(
    form: &BTreeMap<String, String>,
    headers: &BTreeMap<String, String>,
) -> (Option<String>, Option<String>, Option<String>) {
    let auth = headers.get("authorization").cloned();
    if let Some(value) = auth.as_deref() {
        if let Some(encoded) = value.strip_prefix("Basic ") {
            if let Some(decoded) = decode_standard_base64(encoded.trim()) {
                let text = String::from_utf8_lossy(&decoded).into_owned();
                let (client_id, secret) = text.split_once(':').unwrap_or((text.as_str(), ""));
                return (Some(client_id.to_owned()), Some(secret.to_owned()), auth);
            }
        }
    }
    (
        form.get("client_id").cloned(),
        form.get("client_secret").cloned(),
        auth,
    )
}

fn validate_mock_client(
    state: &MockStateInner,
    client_id: &str,
    secret: Option<&str>,
) -> Result<(), &'static str> {
    let Some(client) = state.clients.get(client_id) else {
        return Err("unknown client");
    };
    if let Some(expected) = client.secret.as_deref() {
        if secret != Some(expected) {
            return Err("invalid client secret");
        }
    }
    Ok(())
}

enum MockReply {
    Json {
        status: u16,
        reason: &'static str,
        body: Value,
        headers: Vec<(&'static str, String)>,
    },
    Redirect {
        location: String,
    },
    Raw {
        status: u16,
        reason: &'static str,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    },
}

impl MockReply {
    fn json(status: u16, reason: &'static str, body: Value) -> Self {
        Self::Json {
            status,
            reason,
            body,
            headers: Vec::new(),
        }
    }

    fn error(status: u16, reason: &'static str, error: &str, description: &str) -> Self {
        Self::json(
            status,
            reason,
            json!({"error": error, "error_description": description}),
        )
    }
}

fn register_route(state: &Arc<Mutex<MockStateInner>>, body: &Value) -> MockReply {
    let redirect_uris: Vec<String> = body
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let requested_method = body
        .get("token_endpoint_auth_method")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_owned();
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.registration_requests += 1;
    if guard.fail_registration {
        return MockReply::error(
            400,
            "Bad Request",
            "invalid_client_metadata",
            "registration denied",
        );
    }
    let client_id = guard.new_id("dcr");
    let secret = if guard.dcr_requires_secret {
        Some(guard.new_id("secret"))
    } else {
        None
    };
    let auth_method = if secret.is_some() {
        if requested_method == "client_secret_basic" {
            "client_secret_basic".to_owned()
        } else {
            "client_secret_post".to_owned()
        }
    } else {
        "none".to_owned()
    };
    guard.clients.insert(
        client_id.clone(),
        MockClient {
            secret: secret.clone(),
        },
    );
    guard.last_token_form.insert(
        "__registration_redirect_uris".to_owned(),
        redirect_uris.join(","),
    );
    guard.last_token_form.insert(
        "__registration_grant_types".to_owned(),
        body.get("grant_types")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default(),
    );
    guard.last_token_form.insert(
        "__registration_scope".to_owned(),
        body.get("scope")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    );
    let mut response = json!({
        "client_id": client_id,
        "redirect_uris": redirect_uris,
        "token_endpoint_auth_method": auth_method,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
    });
    if let Some(secret) = secret {
        response["client_secret"] = Value::String(secret);
    }
    MockReply::json(201, "Created", response)
}

fn authorize_route(
    state: &Arc<Mutex<MockStateInner>>,
    query: &BTreeMap<String, String>,
) -> MockReply {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.authorize_requests += 1;
    guard.last_authorize_query = query.clone();
    let client_id = query.get("client_id").cloned().unwrap_or_default();
    let redirect_uri = query.get("redirect_uri").cloned().unwrap_or_default();
    let state_value = query.get("state").cloned().unwrap_or_default();
    let challenge = query.get("code_challenge").cloned().unwrap_or_default();
    let method_ok = query.get("code_challenge_method").map(String::as_str) == Some("S256");
    let response_type_ok = query.get("response_type").map(String::as_str) == Some("code");
    let client_ok = guard.clients.contains_key(&client_id);
    let issuer = guard
        .callback_issuer
        .as_deref()
        .map(|value| format!("&iss={}", percent_encode(value)))
        .unwrap_or_default();
    if guard.deny_authorize {
        return MockReply::Redirect {
            location: format!(
                "{redirect_uri}?error=access_denied&error_description=user%20denied%20the%20request&state={state_value}{issuer}"
            ),
        };
    }
    if !client_ok
        || !method_ok
        || !response_type_ok
        || redirect_uri.is_empty()
        || challenge.is_empty()
    {
        return MockReply::error(
            400,
            "Bad Request",
            "invalid_request",
            "bad authorize request",
        );
    }
    let code = guard.new_id("code");
    let scope = query.get("scope").cloned();
    let resource = query.get("resource").cloned();
    guard.codes.insert(
        code.clone(),
        MockCode {
            client_id,
            redirect_uri: redirect_uri.clone(),
            challenge,
            scope,
            resource,
        },
    );
    MockReply::Redirect {
        location: format!("{redirect_uri}?code={code}&state={state_value}{issuer}"),
    }
}

fn token_route(
    state: &Arc<Mutex<MockStateInner>>,
    form: &BTreeMap<String, String>,
    headers: &BTreeMap<String, String>,
) -> MockReply {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.token_requests += 1;
    guard.last_token_form = form.clone();
    let (client_id, secret, auth) = token_client(form, headers);
    guard.last_token_auth = auth;
    let grant_type = form.get("grant_type").cloned().unwrap_or_default();
    let client_id = client_id.unwrap_or_default();
    match grant_type.as_str() {
        "authorization_code" => {
            guard.exchange_requests += 1;
            let code_value = form.get("code").cloned().unwrap_or_default();
            let Some(code) = guard.codes.remove(&code_value) else {
                return MockReply::error(
                    400,
                    "Bad Request",
                    "invalid_grant",
                    "unknown or used code",
                );
            };
            if code.client_id != client_id {
                return MockReply::error(400, "Bad Request", "invalid_grant", "client mismatch");
            }
            if let Err(reason) = validate_mock_client(&guard, &client_id, secret.as_deref()) {
                return MockReply::error(400, "Bad Request", "invalid_client", reason);
            }
            if form.get("redirect_uri") != Some(&code.redirect_uri) {
                return MockReply::error(
                    400,
                    "Bad Request",
                    "invalid_grant",
                    "redirect_uri mismatch",
                );
            }
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            let computed = base64url_no_pad(&Sha256::digest(verifier.as_bytes()));
            if verifier.is_empty() || computed != code.challenge {
                return MockReply::error(
                    400,
                    "Bad Request",
                    "invalid_grant",
                    "PKCE verification failed",
                );
            }
            if let Some(expected) = code.resource.as_deref() {
                if form.get("resource").map(String::as_str) != Some(expected) {
                    return MockReply::error(
                        400,
                        "Bad Request",
                        "invalid_target",
                        "resource mismatch",
                    );
                }
            }
            let access_token = guard.new_id("at");
            guard.access.insert(access_token.clone());
            let refresh_token = if guard.issue_refresh {
                let token = guard.new_id("rt");
                guard.refresh.insert(token.clone(), client_id.clone());
                Some(token)
            } else {
                None
            };
            let scope = code.scope.clone().or_else(|| form.get("scope").cloned());
            if let Some(scope) = scope.as_deref() {
                guard.token_scopes.push(scope.to_owned());
            }
            let expires_in = guard.expires_in;
            let mut response = json!({
                "access_token": access_token,
                "token_type": "Bearer",
                "scope": scope,
            });
            if let Some(seconds) = expires_in {
                response["expires_in"] = json!(seconds);
            }
            if let Some(refresh_token) = refresh_token {
                response["refresh_token"] = Value::String(refresh_token);
            }
            MockReply::json(200, "OK", response)
        }
        "refresh_token" => {
            guard.refresh_requests += 1;
            if let Some(body) = guard.refresh_failures.pop_front() {
                return MockReply::json(400, "Bad Request", body);
            }
            if guard.refresh_server_error {
                return MockReply::error(
                    503,
                    "Service Unavailable",
                    "temporarily_unavailable",
                    "try again later",
                );
            }
            let refresh_value = form.get("refresh_token").cloned().unwrap_or_default();
            let owner = guard.refresh.get(&refresh_value).cloned();
            let reject = guard.reject_refresh || owner.is_none();
            let owner_matches = owner.as_deref() == Some(client_id.as_str());
            let client_ok = validate_mock_client(&guard, &client_id, secret.as_deref()).is_ok();
            if reject || !owner_matches || !client_ok {
                return MockReply::error(
                    400,
                    "Bad Request",
                    "invalid_grant",
                    "refresh token expired or revoked",
                );
            }
            let access_token = guard.new_id("at");
            guard.access.insert(access_token.clone());
            // Rotate the refresh token: the old one stops working and the
            // response carries the replacement.
            let new_refresh = guard.new_id("rt");
            guard.refresh.remove(&refresh_value);
            guard.refresh.insert(new_refresh.clone(), client_id.clone());
            let scope = guard
                .granted_refresh_scope
                .clone()
                .or_else(|| form.get("scope").cloned());
            if let Some(scope) = scope.as_deref() {
                guard.token_scopes.push(scope.to_owned());
            }
            let expires_in = guard.expires_in;
            let mut response = json!({
                "access_token": access_token,
                "token_type": "Bearer",
                "refresh_token": new_refresh,
                "scope": scope,
            });
            if let Some(seconds) = expires_in {
                response["expires_in"] = json!(seconds);
            }
            MockReply::json(200, "OK", response)
        }
        _ => MockReply::error(
            400,
            "Bad Request",
            "unsupported_grant_type",
            "unsupported grant",
        ),
    }
}

fn mcp_route(
    state: &Arc<Mutex<MockStateInner>>,
    headers: &BTreeMap<String, String>,
    body: &[u8],
) -> MockReply {
    let authorization = headers.get("authorization").cloned();
    let session = headers.get("mcp-session-id").cloned();
    let message: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let method_name = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let id = message.get("id").cloned();
    {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.mcp_requests += 1;
        guard.last_mcp_authorization = authorization.clone();
        if matches!(method_name.as_str(), "server/discover" | "initialize") {
            guard.probes.push((message.clone(), headers.clone()));
            let rejection = guard
                .reject_probe
                .filter(|(method, _)| *method == method_name.as_str());
            let missing_route = method_name == "server/discover"
                && (headers.get("mcp-method") != Some(&method_name)
                    || headers.get("mcp-protocol-version").map(String::as_str)
                        != Some(crate::mcp::MODERN_PROTOCOL_VERSION)
                    || message["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"]
                        != crate::mcp::MODERN_PROTOCOL_VERSION);
            if missing_route || rejection.is_some() {
                let code = rejection.map_or(-32020, |(_, code)| code);
                return MockReply::json(
                    400,
                    "Bad Request",
                    json!({
                        "jsonrpc":"2.0", "id":id,
                        "error":{"code":code, "message":"probe rejected"}
                    }),
                );
            }
        }
        if guard.require_auth {
            let bearer = authorization
                .as_deref()
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::to_owned);
            let valid = bearer
                .as_deref()
                .is_some_and(|token| guard.access.contains(token));
            if !valid {
                guard.mcp_unauthorized += 1;
                let challenge = match guard.challenge_with_resource_metadata.clone() {
                    Some(url) => {
                        format!("Bearer error=\"invalid_token\", resource_metadata=\"{url}\"")
                    }
                    None => "Bearer error=\"invalid_token\"".to_owned(),
                };
                return MockReply::Raw {
                    status: 401,
                    reason: "Unauthorized",
                    headers: vec![
                        ("WWW-Authenticate", challenge),
                        ("Content-Type", "application/json".to_owned()),
                    ],
                    body: br#"{"error":"unauthorized"}"#.to_vec(),
                };
            }
        }
        // 2025-06-18 session-expiry signal: a non-initialize request with an
        // expired session answers 404 once; re-initialize then succeeds.
        if method_name != "initialize" {
            if let Some(session_id) = session.as_deref() {
                if guard.expire_session_once {
                    guard.expire_session_once = false;
                    guard.sessions.remove(session_id);
                    return MockReply::error(
                        404,
                        "Not Found",
                        "session_expired",
                        "session expired",
                    );
                }
            }
        }
    }
    // Notifications (no id) are answered with 202 Accepted.
    let Some(id) = id else {
        return MockReply::Raw {
            status: 202,
            reason: "Accepted",
            headers: Vec::new(),
            body: Vec::new(),
        };
    };
    match method_name.as_str() {
        "server/discover" => MockReply::json(
            200,
            "OK",
            json!({
                "jsonrpc":"2.0", "id":id, "result":{
                    "supportedVersions":[crate::mcp::MODERN_PROTOCOL_VERSION],
                    "serverInfo":{"name":"protected","version":"1"},
                    "capabilities":{}
                }
            }),
        ),
        "initialize" => {
            let session = {
                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                let session = guard.new_id("session");
                guard.sessions.insert(session.clone());
                session
            };
            MockReply::Json {
                status: 200,
                reason: "OK",
                body: json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "mock-oauth-mcp", "version": "0.1.0"}
                    }
                }),
                headers: vec![("Mcp-Session-Id", session)],
            }
        }
        "tools/list" => MockReply::json(
            200,
            "OK",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [{
                        "name": "echo",
                        "description": "Echo text back",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"text": {"type": "string"}},
                            "required": ["text"]
                        }
                    }]
                }
            }),
        ),
        "tools/call" => {
            let arguments = message
                .get("params")
                .and_then(|params| params.get("arguments"))
                .cloned()
                .unwrap_or(Value::Null);
            let text = arguments
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .mcp_tool_calls += 1;
            MockReply::json(
                200,
                "OK",
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{"type": "text", "text": format!("echo:{text}")}],
                        "isError": false
                    }
                }),
            )
        }
        "ping" => MockReply::json(200, "OK", json!({"jsonrpc": "2.0", "id": id, "result": {}})),
        other => MockReply::json(
            200,
            "OK",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("method not found: {other}")}
            }),
        ),
    }
}

async fn handle_mock_connection(
    mut stream: TcpStream,
    state: Arc<Mutex<MockStateInner>>,
) -> Option<()> {
    let request = read_request(&mut stream).await?;
    let (path, query) = parse_query_pairs(&request.target);
    let method = request.method.as_str();

    let reply = if method == "GET" && path == "/custom/resource-metadata" {
        let metadata = {
            let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            guard.custom_metadata_hits += 1;
            guard.metadata_headers.push(request.headers.clone());
            guard.protected_metadata()
        };
        MockReply::json(200, "OK", metadata)
    } else if method == "GET" && path.starts_with("/.well-known/oauth-protected-resource") {
        let metadata = {
            let guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.standard_resource_metadata {
                Some(guard.protected_metadata())
            } else {
                None
            }
        };
        match metadata {
            Some(metadata) => MockReply::json(200, "OK", metadata),
            None => MockReply::error(404, "Not Found", "not_found", "no metadata"),
        }
    } else if method == "GET"
        && (path == "/.well-known/oauth-authorization-server"
            || path == "/.well-known/openid-configuration")
    {
        let is_openid = path.contains("openid-configuration");
        let metadata = {
            let guard = state.lock().unwrap_or_else(PoisonError::into_inner);
            let allowed = match guard.metadata_style {
                MetadataStyle::Both => true,
                MetadataStyle::OpenIdOnly => is_openid,
                MetadataStyle::None => false,
            };
            if allowed {
                Some(guard.as_metadata())
            } else {
                None
            }
        };
        match metadata {
            Some(metadata) => MockReply::json(200, "OK", metadata),
            None => MockReply::error(404, "Not Found", "not_found", "no metadata"),
        }
    } else if method == "POST" && path == "/register" {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        register_route(&state, &body)
    } else if method == "GET" && path == "/authorize" {
        authorize_route(&state, &query)
    } else if method == "POST" && path == "/token" {
        let form = parse_form(&request.body);
        token_route(&state, &form, &request.headers)
    } else if path == MCP_PATH && method == "DELETE" {
        state.lock().expect("state").delete_authorization =
            request.headers.get("authorization").cloned();
        MockReply::Raw {
            status: 200,
            reason: "OK",
            headers: Vec::new(),
            body: Vec::new(),
        }
    } else if path == MCP_PATH && method == "POST" {
        mcp_route(&state, &request.headers, &request.body)
    } else {
        MockReply::error(404, "Not Found", "not_found", "unknown route")
    };

    match reply {
        MockReply::Json {
            status,
            reason,
            body,
            headers,
        } => {
            let mut all: Vec<(&str, String)> =
                vec![("Content-Type", "application/json".to_owned())];
            all.extend(headers);
            write_mock_response(
                &mut stream,
                status,
                reason,
                &all,
                body.to_string().as_bytes(),
            )
            .await;
        }
        MockReply::Redirect { location } => {
            write_mock_response(&mut stream, 302, "Found", &[("Location", location)], b"").await;
        }
        MockReply::Raw {
            status,
            reason,
            headers,
            body,
        } => {
            write_mock_response(&mut stream, status, reason, &headers, &body).await;
        }
    }
    Some(())
}

// ---------------------------------------------------------------------------
// Browser simulation (injected opener) + flow helpers
// ---------------------------------------------------------------------------

fn capturing_opener() -> (
    OAuthBrowserOpener,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let opener: OAuthBrowserOpener = Arc::new(move |url: &str| {
        let _ = tx.send(url.to_owned());
        Ok(())
    });
    (opener, rx)
}

struct BrowserOutcome {
    authorize_status: u16,
    callback_status: u16,
    callback_body: String,
}

/// Simulate a browser following the authorization URL: GET `/authorize` without
/// following redirects, then GET the redirect `Location` (the loopback
/// callback). `tamper` can rewrite the callback URL's `state` first.
async fn browser_follow_with(auth_url: &str, tamper_state: bool) -> BrowserOutcome {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("browser client");
    let authorize = client
        .get(auth_url)
        .send()
        .await
        .expect("authorize request");
    let authorize_status = authorize.status().as_u16();
    let location = authorize
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let Some(location) = location else {
        return BrowserOutcome {
            authorize_status,
            callback_status: 0,
            callback_body: String::new(),
        };
    };
    let mut callback_url = Url::parse(&location).expect("callback url");
    if tamper_state {
        let pairs: Vec<(String, String)> = callback_url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        callback_url.set_query(None);
        {
            let mut query = callback_url.query_pairs_mut();
            for (key, value) in pairs {
                if key == "state" {
                    query.append_pair("state", "tampered-state");
                } else {
                    query.append_pair(&key, &value);
                }
            }
        }
    }
    let callback = client
        .get(callback_url)
        .send()
        .await
        .expect("callback request");
    let callback_status = callback.status().as_u16();
    let callback_body = callback.text().await.unwrap_or_default();
    BrowserOutcome {
        authorize_status,
        callback_status,
        callback_body,
    }
}

async fn browser_follow(auth_url: &str) -> BrowserOutcome {
    browser_follow_with(auth_url, false).await
}

async fn run_flow(
    server: &MockServer,
    store: &OAuthTokenStore,
    config: Option<McpOAuthConfig>,
) -> Result<StoredServerAuth, OAuthError> {
    run_flow_configured(server, store, config, None, false).await
}

async fn run_flow_configured(
    server: &MockServer,
    store: &OAuthTokenStore,
    config: Option<McpOAuthConfig>,
    timeout: Option<Duration>,
    tamper_state: bool,
) -> Result<StoredServerAuth, OAuthError> {
    let (opener, mut rx) = capturing_opener();
    let browser = tokio::spawn(async move {
        let url = rx.recv().await.expect("authorization URL was not opened");
        browser_follow_with(&url, tamper_state).await
    });
    let mut flow = McpOAuthFlow::new("remote", server.mcp_url(), config, store.clone())
        .with_opener(opener)
        .with_timeout(timeout.unwrap_or(Duration::from_secs(5)));
    if timeout == Some(Duration::from_millis(50)) {
        // Very short timeouts do not need the browser task to finish.
        flow = flow.with_timeout(Duration::from_millis(50));
    }
    let result = flow.run().await;
    let _ = browser.await;
    result
}

fn temp_store() -> (TempDir, OAuthTokenStore) {
    let dir = TempDir::new().expect("tempdir");
    let store = OAuthTokenStore::new(dir.path().join("mcp-oauth.json"));
    (dir, store)
}

fn empty_config() -> McpOAuthConfig {
    McpOAuthConfig::default()
}

fn config_with<F: FnOnce(&mut McpOAuthConfig)>(f: F) -> McpOAuthConfig {
    let mut config = McpOAuthConfig::default();
    f(&mut config);
    config
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

// ---------------------------------------------------------------------------
// ToolContext collaborators (minimal)
// ---------------------------------------------------------------------------

struct AllowRequester;

#[async_trait]
impl PermissionRequester for AllowRequester {
    async fn request(
        &self,
        _request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        Ok(PermissionDecision::Allow)
    }
}

struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}
    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }
    fn invalidate(&self, _path: &Path) {}
    fn clear(&self) {}
}

struct NoopSnapshotManager;

#[async_trait]
impl SnapshotManager for NoopSnapshotManager {
    async fn snapshot(
        &self,
        session_id: uuid::Uuid,
        message_id: uuid::Uuid,
        paths: &[std::path::PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Ok(SnapshotRecord {
            id: uuid::Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid: String::new(),
            files: paths
                .iter()
                .map(|path| opencode_core::normalize_path(path))
                .collect(),
            created_at: opencode_core::now_millis(),
        })
    }
    async fn restore(&self, _snapshot_id: uuid::Uuid) -> Result<(), SnapshotError> {
        Ok(())
    }
    async fn latest(
        &self,
        _session_id: uuid::Uuid,
    ) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

fn tool_context(workspace: &Path) -> ToolContext {
    ToolContext {
        session_id: uuid::Uuid::new_v4(),
        message_id: uuid::Uuid::new_v4(),
        call_id: "oauth-test".to_owned(),
        workspace_root: workspace.to_path_buf(),
        working_dir: workspace.to_path_buf(),
        agent_mode: AgentMode::Build,
        cancel: tokio_util::sync::CancellationToken::new(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: Arc::new(AllowRequester),
        events: EventBus::default(),
    }
}

fn echo_tool(manager: &McpManager) -> Arc<dyn Tool> {
    manager
        .tools()
        .into_iter()
        .find(|tool| tool.name() == "remote_echo")
        .expect("remote_echo tool registered")
}

async fn call_echo(manager: &McpManager, workspace: &Path, text: &str) -> String {
    let tool = echo_tool(manager);
    let context = tool_context(workspace);
    let output = tool
        .execute(json!({ "text": text }), &context)
        .await
        .expect("echo tool call");
    output.content
}

// ---------------------------------------------------------------------------
// Pure helpers: PKCE, base64url, URL validation, WWW-Authenticate, store
// ---------------------------------------------------------------------------

#[test]
fn pkce_matches_the_rfc7636_s256_test_vector() {
    // RFC 7636 Appendix B.
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let challenge = base64url_no_pad(&Sha256::digest(verifier.as_bytes()));
    assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
}

#[test]
fn generated_pkce_pairs_are_valid_and_unique() {
    let (verifier, challenge) = generate_pkce();
    assert_eq!(verifier.len(), 43);
    assert!(verifier
        .chars()
        .all(|character| character.is_ascii_alphanumeric()
            || character == '-'
            || character == '_'));
    assert_eq!(
        challenge,
        base64url_no_pad(&Sha256::digest(verifier.as_bytes()))
    );
    assert_ne!(challenge, verifier);
    let (other_verifier, other_challenge) = generate_pkce();
    assert_ne!(verifier, other_verifier);
    assert_ne!(challenge, other_challenge);
    let state = generate_state();
    assert_eq!(state.len(), 43);
    assert_ne!(state, generate_state());
}

#[test]
fn base64_encoders_match_known_vectors() {
    assert_eq!(base64url_no_pad(b""), "");
    assert_eq!(base64url_no_pad(b"f"), "Zg");
    assert_eq!(base64url_no_pad(b"fo"), "Zm8");
    assert_eq!(base64url_no_pad(b"foo"), "Zm9v");
    assert_eq!(base64url_no_pad(&[0xfb, 0xff, 0xfe]), "-__-");
    assert_eq!(base64_standard(b"foo"), "Zm9v");
    assert_eq!(base64_standard(b"fo"), "Zm8=");
    assert_eq!(base64_standard(b"f"), "Zg==");
    assert_eq!(base64_standard(b"client:secret"), "Y2xpZW50OnNlY3JldA==");
}

#[test]
fn endpoint_url_validation_allows_https_and_loopback_http_only() {
    assert!(validate_endpoint_url("https://auth.example.com/authorize", "endpoint").is_ok());
    assert!(validate_endpoint_url("http://127.0.0.1:8080/token", "endpoint").is_ok());
    assert!(validate_endpoint_url("http://localhost:8080/token", "endpoint").is_ok());
    assert!(validate_endpoint_url("http://[::1]:8080/token", "endpoint").is_ok());
    for bad in [
        "http://auth.example.com/authorize",
        "http://192.168.1.10/token",
        "ftp://auth.example.com/authorize",
        "javascript:alert(1)",
        "https://user:pass@auth.example.com/authorize",
        "https://auth.example.com/authorize#fragment",
        "",
    ] {
        let error = validate_endpoint_url(bad, "endpoint").expect_err(bad);
        assert!(
            !error.message().contains("pass@") && !error.message().contains("user:pass"),
            "error leaked URL credentials: {error}"
        );
    }
    let error = validate_endpoint_url("http://auth.example.com/authorize", "endpoint")
        .expect_err("plain http off loopback");
    assert!(error.message().contains("https"), "{error}");
    let error =
        validate_browser_url("http://evil.example.com/authorize").expect_err("browser http");
    assert!(error.message().contains("https"), "{error}");
    assert!(validate_browser_url("https://accounts.example.com/oauth?client_id=x").is_ok());
    assert!(validate_browser_url("http://127.0.0.1:1234/authorize").is_ok());
    assert!(validate_browser_url("file:///etc/passwd").is_err());
    assert!(validate_browser_url("javascript:alert(1)").is_err());
}

#[test]
fn www_authenticate_parsing_handles_resource_metadata_and_errors() {
    let parsed = parse_www_authenticate(
        "Bearer resource_metadata=\"https://mcp.example.com/.well-known/oauth-protected-resource\", error=\"invalid_token\", scope=\"mcp\"",
    );
    assert_eq!(
        parsed.resource_metadata.as_deref(),
        Some("https://mcp.example.com/.well-known/oauth-protected-resource")
    );
    assert_eq!(parsed.error.as_deref(), Some("invalid_token"));
    let bare = parse_www_authenticate("Bearer");
    assert_eq!(bare, BearerChallenge::default());
    let unquoted = parse_www_authenticate(
        "Bearer error=invalid_token, resource_metadata=http://127.0.0.1:9/meta",
    );
    assert_eq!(
        unquoted.resource_metadata.as_deref(),
        Some("http://127.0.0.1:9/meta")
    );
    assert_eq!(unquoted.error.as_deref(), Some("invalid_token"));
    let other = parse_www_authenticate("Basic realm=\"x\"");
    assert_eq!(other, BearerChallenge::default());
}

#[test]
fn token_store_writes_0600_atomically_persists_and_removes_empty_file() {
    let (dir, store) = temp_store();
    let path = store.path().to_path_buf();
    let auth = StoredServerAuth {
        server_url: "http://127.0.0.1:9/mcp".to_owned(),
        resource: Some("http://127.0.0.1:9/mcp".to_owned()),
        tokens: StoredTokens {
            access_token: "at-secret-value".to_owned(),
            refresh_token: Some("rt-secret-value".to_owned()),
            token_type: Some("Bearer".to_owned()),
            scope: Some("mcp:tools".to_owned()),
            expires_at: Some(opencode_core::now_millis() + 60_000),
        },
        client: Some(StoredOAuthClient {
            client_id: "client-1".to_owned(),
            client_secret: Some("client-secret-value".to_owned()),
            redirect_uris: vec!["http://127.0.0.1:9/callback".to_owned()],
            token_endpoint_auth_method: Some("client_secret_post".to_owned()),
        }),
        discovery: None,
        updated_at: opencode_core::now_millis(),
    };
    store
        .write_server("remote", &auth)
        .expect("write token store");
    assert!(path.exists());
    #[cfg(unix)]
    assert_eq!(mode_of(&path), 0o600, "token file must be 0600");
    // Atomic write: no temp files linger next to the store.
    let leftovers: Vec<String> = std::fs::read_dir(dir.path())
        .expect("list dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "mcp-oauth.json")
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

    // A fresh store instance reads the same persisted entry.
    let reopened = OAuthTokenStore::new(&path);
    let loaded = reopened
        .read_server("remote")
        .expect("read")
        .expect("entry");
    assert_eq!(loaded, auth);
    assert_eq!(
        reopened.servers().expect("servers"),
        vec!["remote".to_owned()]
    );

    // Unknown server: None. Removing an unknown server is a no-op.
    assert!(reopened.read_server("other").expect("read").is_none());
    assert!(!reopened.remove_server("other").expect("remove"));

    // Sign-out removes the entry; the empty file is deleted.
    assert!(reopened.remove_server("remote").expect("remove"));
    assert!(!path.exists(), "empty token file should be removed");
    assert!(reopened.read_server("remote").expect("read").is_none());
}

#[test]
fn token_store_rejects_corrupt_json_without_overwriting_it() {
    let (dir, store) = temp_store();
    std::fs::write(store.path(), "{ not json").expect("write corrupt");
    let error = store.read_server("remote").expect_err("corrupt store");
    assert_eq!(error.kind(), OAuthErrorKind::Storage);
    assert!(error.message().contains("not valid JSON"), "{error}");
    let error = store
        .write_server(
            "remote",
            &StoredServerAuth {
                server_url: "http://127.0.0.1:9/mcp".to_owned(),
                resource: None,
                tokens: StoredTokens::default(),
                client: None,
                discovery: None,
                updated_at: 0,
            },
        )
        .expect_err("write over corrupt store must fail");
    assert_eq!(error.kind(), OAuthErrorKind::Storage);
    assert_eq!(
        std::fs::read_to_string(store.path()).expect("still corrupt"),
        "{ not json"
    );
    let _ = dir;
}

#[test]
fn oauth_config_setting_parses_bool_and_table_shapes() {
    let enabled: McpOAuthSetting =
        oauth_setting_from_value(&toml::Value::Boolean(true)).expect("bool true");
    assert!(enabled.is_enabled());
    assert!(enabled.config().is_none());
    let disabled = oauth_setting_from_value(&toml::Value::Boolean(false)).expect("bool false");
    assert!(!disabled.is_enabled());
    let table: toml::Table =
        toml::from_str("client_id = \"cid\"\nscope = \"mcp:tools\"\nclient_secret = \"shh\"\n")
            .expect("toml table");
    let parsed = oauth_setting_from_value(&toml::Value::Table(table)).expect("table");
    assert!(parsed.is_enabled());
    let config = parsed.config().expect("config");
    assert_eq!(config.client_id.as_deref(), Some("cid"));
    assert_eq!(config.scope.as_deref(), Some("mcp:tools"));
    assert_eq!(config.client_secret.as_deref(), Some("shh"));
    let bad = oauth_setting_from_value(&toml::Value::String("yes".to_owned())).expect_err("string");
    assert!(bad.contains("boolean or a table"), "{bad}");
}

// ---------------------------------------------------------------------------
// Discovery + registration
// ---------------------------------------------------------------------------

#[tokio::test]
async fn discovery_reads_protected_resource_and_authorization_server_metadata() {
    let server = MockServer::start().await;
    let http = oauth_http_client(Duration::from_secs(5)).expect("client");
    let discovery = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect("discover");
    assert_eq!(
        discovery.authorization_endpoint,
        format!("{}/authorize", server.base)
    );
    assert_eq!(discovery.token_endpoint, format!("{}/token", server.base));
    assert_eq!(
        discovery.registration_endpoint.as_deref(),
        Some(format!("{}/register", server.base).as_str())
    );
    assert_eq!(discovery.resource, format!("{}/mcp", server.base));
    assert_eq!(discovery.issuer.as_deref(), Some(server.base.as_str()));
    assert!(discovery
        .token_endpoint_auth_methods_supported
        .iter()
        .any(|m| m == "none"));
}

#[tokio::test]
async fn discovery_uses_the_www_authenticate_resource_metadata_hint() {
    let server = MockServer::start().await;
    server.with(|state| {
        state.standard_resource_metadata = false;
        state.custom_resource_metadata = true;
        state.metadata_style = MetadataStyle::Both;
    });
    let http = oauth_http_client(Duration::from_secs(5)).expect("client");
    // Without a caller-supplied hint discovery makes exactly one MCP probe.
    let fallback = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect("fallback");
    assert_eq!(fallback.resource, format!("{}/mcp", server.base));
    assert_eq!(server.with(|state| state.mcp_requests), 1);
    assert_eq!(server.with(|state| state.custom_metadata_hits), 1);
    // With the 401 challenge hint, the custom protected-resource metadata is read.
    let hint = format!(
        "Bearer error=\"invalid_token\", resource_metadata=\"{}/custom/resource-metadata\"",
        server.base
    );
    let hinted = discover(&server.mcp_url(), None, &http, Some(&hint), None)
        .await
        .expect("hint discovery");
    assert_eq!(hinted.resource, format!("{}/mcp", server.base));
    assert_eq!(server.with(|state| state.custom_metadata_hits), 2);
    assert_eq!(server.with(|state| state.mcp_requests), 1);
}

#[tokio::test]
async fn sign_in_probes_the_selected_protocol_without_tokens_or_session_headers() {
    use McpProtocol::{Auto, Legacy, Modern};
    for preference in [None, Some(Legacy), Some(Modern), Some(Auto)] {
        let server = MockServer::start().await;
        let (_dir, store) = temp_store();
        server.with(|state| state.standard_resource_metadata = false);
        let opener: OAuthBrowserOpener = Arc::new(|_| {
            Err(OAuthError::new(
                OAuthErrorKind::Browser,
                "test stopped before authorization",
            ))
        });
        let error = McpOAuthFlow::new("remote", server.mcp_url(), None, store.clone())
            .with_protocol(preference)
            .with_opener(opener)
            .run()
            .await
            .expect_err("no browser in this test");
        assert_eq!(error.kind(), OAuthErrorKind::Browser);
        assert!(store.read_server("remote").unwrap().is_none());
        server.with(|state| {
            assert_eq!(state.custom_metadata_hits, 1);
            assert_eq!(state.probes.len(), 1);
            let (request, headers) = &state.probes[0];
            assert!(!headers.contains_key("authorization"));
            assert!(!headers.contains_key("mcp-session-id"));
            assert!(!headers.contains_key("mcp-name"));
            assert_eq!(headers["accept"], "application/json, text/event-stream");
            if matches!(preference, Some(Modern | Auto)) {
                assert_eq!(headers["mcp-method"], "server/discover");
                assert_eq!(
                    headers["mcp-protocol-version"],
                    crate::mcp::MODERN_PROTOCOL_VERSION
                );
                assert_eq!(request["method"], "server/discover");
                assert_eq!(request["params"], modern::params(json!({})));
            } else {
                assert_eq!(request["method"], "initialize");
                assert_eq!(request["params"], protocol::initialize_params());
                assert!(!headers.contains_key("mcp-method"));
                assert!(!headers.contains_key("mcp-protocol-version"));
            }
        });
    }
}

#[tokio::test]
async fn challenge_fallback_is_bounded_and_never_downgrades_explicit_modern_errors() {
    use McpProtocol::{Auto, Legacy, Modern};
    let http = oauth_http_client(Duration::from_secs(5)).unwrap();
    for (preference, first, code, second) in [
        (Some(Auto), "server/discover", -32601, Some("initialize")),
        (None, "initialize", -32601, Some("server/discover")),
        (None, "initialize", -32022, Some("server/discover")),
        (Some(Auto), "server/discover", -32022, None),
        (Some(Auto), "server/discover", -32020, None),
        (Some(Modern), "server/discover", -32601, None),
        (Some(Legacy), "initialize", -32601, None),
    ] {
        let server = MockServer::start().await;
        server.with(|state| state.reject_probe = Some((first, code)));
        let url = Url::parse(&server.mcp_url()).unwrap();
        let challenge = probe_resource_challenge(&http, &url, preference).await;
        assert_eq!(challenge.is_some(), second.is_some());
        server.with(|state| {
            let methods = state
                .probes
                .iter()
                .map(|(message, _)| message["method"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(
                methods,
                std::iter::once(first).chain(second).collect::<Vec<_>>()
            );
            for (message, headers) in &state.probes {
                assert!(!headers.contains_key("authorization"));
                assert_eq!(
                    headers.contains_key("mcp-method"),
                    message["method"] == "server/discover"
                );
            }
        });
    }
}

#[tokio::test]
async fn refresh_without_cached_discovery_uses_the_registered_modern_probe_once() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let mut auth = run_flow(&server, &store, None).await.unwrap();
    auth.discovery = None;
    auth.tokens.expires_at = Some(now_millis() - 1);
    store.write_server("remote", &auth).unwrap();
    server.with(|state| {
        state.probes.clear();
        state.custom_metadata_hits = 0;
        state.standard_resource_metadata = false;
        state.reject_probe = Some(("initialize", -32601));
    });
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store);
    let mut config = server.config("remote");
    config.protocol = Some(McpProtocol::Modern);
    manager.connect(&config).await.unwrap();
    manager.shutdown().await;
    server.with(|state| {
        assert_eq!(state.probes.len(), 2);
        assert_eq!(state.custom_metadata_hits, 1);
        assert_eq!(state.refresh_requests, 1);
        assert_eq!(state.probes[0].0["method"], "server/discover");
        assert!(!state.probes[0].1.contains_key("authorization"));
        assert_eq!(state.probes[1].0["method"], "server/discover");
        assert!(state.probes[1].1["authorization"].starts_with("Bearer "));
    });
}

#[tokio::test]
async fn refresh_reuses_the_original_challenge_and_never_forwards_credentials_to_metadata() {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    let (_dir, store) = temp_store();
    let mut auth = run_flow(&server, &store, None).await.unwrap();
    auth.discovery = None;
    store.write_server("remote", &auth).unwrap();
    let oauth = HttpOAuth::new(
        "remote",
        &server.mcp_url(),
        None,
        store,
        Arc::default(),
        Arc::default(),
    )
    .unwrap()
    .with_protocol(Some(McpProtocol::Auto));
    let probes_before = server.with(|state| state.mcp_requests);
    let hint = format!(
        r#"Bearer resource_metadata="{}/custom/resource-metadata""#,
        other.base
    );
    let error = oauth
        .refresh_after_unauthorized(Some(&auth.tokens.access_token), Some(&hint))
        .await
        .expect_err("different resource origin");
    assert_eq!(error.kind(), OAuthErrorKind::Discovery);
    assert_eq!(server.with(|state| state.mcp_requests), probes_before);
    assert_eq!(server.with(|state| state.refresh_requests), 0);
    other.with(|state| {
        assert_eq!(state.metadata_headers.len(), 1);
        let headers = &state.metadata_headers[0];
        assert!(!headers.contains_key("authorization"));
        assert!(!headers.contains_key("mcp-method"));
        assert!(!headers.contains_key("mcp-session-id"));
        assert_eq!(state.token_requests, 0);
        assert_eq!(state.mcp_requests, 0);
        // Claiming the original resource still cannot redirect the token.
        state.protected_resource_override = Some(server.mcp_url());
    });
    let error = oauth
        .refresh_after_unauthorized(Some(&auth.tokens.access_token), Some(&hint))
        .await
        .expect_err("untrusted cross-origin token host");
    assert_eq!(error.kind(), OAuthErrorKind::Discovery);
    assert_eq!(other.with(|state| state.token_requests), 0);
    let hint = format!(
        r#"Bearer resource_metadata="{}/custom/resource-metadata""#,
        server.base
    );
    server
        .with(|state| state.protected_resource_override = Some(format!("{}/another", server.base)));
    let error = oauth
        .refresh_after_unauthorized(Some(&auth.tokens.access_token), Some(&hint))
        .await
        .expect_err("changed resource on the same origin");
    assert_eq!(error.kind(), OAuthErrorKind::Discovery);
    assert_eq!(server.with(|state| state.refresh_requests), 0);
    server.with(|state| state.protected_resource_override = None);
    let replacement = oauth
        .refresh_after_unauthorized(Some(&auth.tokens.access_token), Some(&hint))
        .await
        .unwrap();
    assert_ne!(replacement, auth.tokens.access_token);
    assert_eq!(server.with(|state| state.mcp_requests), probes_before);
    assert_eq!(server.with(|state| state.refresh_requests), 1);
}

#[tokio::test]
async fn silent_refresh_keeps_the_delegated_host_from_config_or_sign_in() {
    let resource = MockServer::start().await;
    let issuer = MockServer::start().await;
    let (_dir, store) = temp_store();
    let mut auth = run_flow(&issuer, &store, None).await.unwrap();
    auth.server_url = resource.mcp_url();
    auth.resource = Some(resource.mcp_url());
    auth.discovery = None;
    store.write_server("remote", &auth).unwrap();
    let explicit = config_with(|cfg| {
        cfg.auth_server_metadata_url = Some(format!(
            "{}/.well-known/oauth-authorization-server",
            issuer.base
        ));
    });
    let mut access = auth.tokens.access_token;
    for config in [Some(explicit), None] {
        let oauth = HttpOAuth::new(
            "remote",
            &resource.mcp_url(),
            config,
            store.clone(),
            Arc::default(),
            Arc::default(),
        )
        .unwrap()
        .with_protocol(Some(McpProtocol::Modern));
        let hint = format!(
            r#"Bearer resource_metadata="{}/custom/resource-metadata""#,
            resource.base
        );
        let refreshed = oauth
            .refresh_after_unauthorized(Some(&access), Some(&hint))
            .await
            .unwrap();
        assert_ne!(access, refreshed);
        access = refreshed;
        let saved = store.read_server("remote").unwrap().unwrap();
        assert_eq!(saved.resource, Some(resource.mcp_url()));
        assert_eq!(
            saved.discovery.unwrap().token_endpoint,
            format!("{}/token", issuer.base)
        );
    }
    resource.with(|state| {
        assert_eq!(state.mcp_requests, 0);
        assert_eq!(state.custom_metadata_hits, 0);
        assert_eq!(state.token_requests, 0);
    });
    assert_eq!(issuer.with(|state| state.refresh_requests), 2);
}

#[tokio::test]
async fn discovery_supports_openid_connect_metadata_only() {
    let server = MockServer::start().await;
    server.with(|state| {
        state.metadata_style = MetadataStyle::OpenIdOnly;
    });
    let http = oauth_http_client(Duration::from_secs(5)).expect("client");
    let discovery = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect("openid discovery");
    assert_eq!(discovery.token_endpoint, format!("{}/token", server.base));

    server.with(|state| state.metadata_style = MetadataStyle::None);
    let error = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect_err("no metadata");
    assert_eq!(error.kind(), OAuthErrorKind::Discovery);
    assert!(
        error.message().contains("no authorization server metadata"),
        "{error}"
    );
}

#[tokio::test]
async fn discovery_honours_configured_metadata_url_and_rejects_unsafe_endpoints() {
    let server = MockServer::start().await;
    server.with(|state| {
        state.standard_resource_metadata = false;
        state.metadata_style = MetadataStyle::Both;
        state.protected_resource_override = Some("https://other.example/resource".to_owned());
    });
    let http = oauth_http_client(Duration::from_secs(5)).expect("client");
    let error = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect_err("resource on another origin");
    assert_eq!(error.kind(), OAuthErrorKind::Discovery);
    assert!(error.message().contains("different origin"), "{error}");

    let server = MockServer::start().await;
    server.with(|state| {
        state.metadata_token_endpoint_override = Some("http://insecure.example/token".to_owned());
    });
    let error = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect_err("non-loopback http token endpoint");
    assert_eq!(error.kind(), OAuthErrorKind::Discovery);
    assert!(error.message().contains("https"), "{error}");

    let server = MockServer::start().await;
    server.with(|state| {
        state.standard_resource_metadata = false;
        state.metadata_style = MetadataStyle::Both;
    });
    let config = config_with(|cfg| {
        cfg.auth_server_metadata_url =
            Some(format!("{}/.well-known/openid-configuration", server.base));
    });
    let discovery = discover(&server.mcp_url(), Some(&config), &http, None, None)
        .await
        .expect("configured metadata url");
    assert_eq!(discovery.token_endpoint, format!("{}/token", server.base));
    assert_eq!(discovery.resource, format!("{}/mcp", server.base));
}

#[tokio::test]
async fn dynamic_client_registration_requests_loopback_redirect_and_pkce_grants() {
    let server = MockServer::start().await;
    let http = oauth_http_client(Duration::from_secs(5)).expect("client");
    let discovery = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect("discover");
    let endpoint = discovery
        .registration_endpoint
        .clone()
        .expect("registration endpoint");
    let redirect = "http://127.0.0.1:43210/callback";
    let client = register_client(&endpoint, redirect, Some("mcp:tools"), &discovery, &http)
        .await
        .expect("register");
    assert!(client.client_id.starts_with("dcr-"));
    assert_eq!(client.redirect_uris, vec![redirect.to_owned()]);
    assert_eq!(client.token_endpoint_auth_method.as_deref(), Some("none"));
    assert!(client.client_secret.is_none());
    let (registration_requests, form) =
        server.with(|state| (state.registration_requests, state.last_token_form.clone()));
    assert_eq!(registration_requests, 1);
    assert_eq!(
        form.get("__registration_redirect_uris").map(String::as_str),
        Some(redirect)
    );
    assert_eq!(
        form.get("__registration_grant_types").map(String::as_str),
        Some("authorization_code,refresh_token")
    );
    assert_eq!(
        form.get("__registration_scope").map(String::as_str),
        Some("mcp:tools")
    );

    // A confidential DCR client gets a secret + client_secret_post.
    let server = MockServer::start().await;
    server.with(|state| state.dcr_requires_secret = true);
    let discovery = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect("discover");
    let endpoint = discovery
        .registration_endpoint
        .clone()
        .expect("registration endpoint");
    let client = register_client(&endpoint, redirect, None, &discovery, &http)
        .await
        .expect("register secret client");
    assert!(client.client_secret.is_some());
    assert_eq!(
        client.token_endpoint_auth_method.as_deref(),
        Some("client_secret_post")
    );
}

#[tokio::test]
async fn registration_errors_are_clean_and_secret_free() {
    let server = MockServer::start().await;
    server.with(|state| state.fail_registration = true);
    let store = temp_store().1;
    let error = run_flow(&server, &store, None)
        .await
        .expect_err("registration failure");
    assert_eq!(error.kind(), OAuthErrorKind::Registration);
    assert!(
        error.message().contains("invalid_client_metadata"),
        "{error}"
    );
    assert!(error.message().contains("rejected"), "{error}");
    assert!(!error.message().contains("at-"), "{error}");
    assert!(store.read_server("remote").expect("read").is_none());
    assert_eq!(
        server.with(|state| state.authorize_requests),
        0,
        "no browser step on DCR failure"
    );
}

#[tokio::test]
async fn flow_requires_dynamic_registration_or_configured_client() {
    let server = MockServer::start().await;
    server.with(|state| state.dcr_enabled = false);
    let store = temp_store().1;
    let error = run_flow(&server, &store, None)
        .await
        .expect_err("no DCR endpoint");
    assert_eq!(error.kind(), OAuthErrorKind::Registration);
    assert!(
        error.message().contains("dynamic client registration"),
        "{error}"
    );
    assert!(error.message().contains("client_id"), "{error}");
}

// ---------------------------------------------------------------------------
// Full sign-in flow
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_sign_in_exchanges_pkce_code_stores_0600_tokens_and_connects_tools() {
    let server = MockServer::start().await;
    let (dir, store) = temp_store();
    let workspace = TempDir::new().expect("workspace");
    let auth = run_flow(&server, &store, Some(empty_config()))
        .await
        .expect("sign in");
    assert!(auth.tokens.access_token.starts_with("at-"));
    assert!(auth
        .tokens
        .refresh_token
        .as_deref()
        .is_some_and(|token| token.starts_with("rt-")));
    assert_eq!(auth.server_url, server.mcp_url());
    assert_eq!(auth.resource.as_deref(), Some(server.mcp_url().as_str()));
    let client = auth.client.clone().expect("registered client");
    assert!(client.client_id.starts_with("dcr-"));
    assert!(client
        .redirect_uris
        .iter()
        .any(|uri| uri.starts_with("http://127.0.0.1:") && uri.ends_with("/callback")));

    // The authorize request carried PKCE S256 + state + resource; the token
    // request carried a code_verifier that the mock verified against the
    // challenge (a wrong verifier would have been rejected).
    let (authorize_query, form, registration_requests, exchange_requests) = server.with(|state| {
        (
            state.last_authorize_query.clone(),
            state.last_token_form.clone(),
            state.registration_requests,
            state.exchange_requests,
        )
    });
    assert_eq!(
        authorize_query.get("response_type").map(String::as_str),
        Some("code")
    );
    assert_eq!(
        authorize_query
            .get("code_challenge_method")
            .map(String::as_str),
        Some("S256")
    );
    assert!(authorize_query
        .get("code_challenge")
        .is_some_and(|value| !value.is_empty()));
    assert!(authorize_query
        .get("state")
        .is_some_and(|value| value.len() >= 32));
    assert_eq!(
        authorize_query.get("resource").map(String::as_str),
        Some(server.mcp_url().as_str())
    );
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("authorization_code")
    );
    assert!(form
        .get("code_verifier")
        .is_some_and(|value| value.len() >= 43));
    assert_eq!(
        form.get("resource").map(String::as_str),
        Some(server.mcp_url().as_str())
    );
    assert_eq!(registration_requests, 1);
    assert_eq!(exchange_requests, 1);
    assert!(
        !authorize_query.contains_key("scope"),
        "no scope configured → none requested"
    );

    // Persist via run_and_store in another flow? Here write the returned auth
    // exactly like run_and_store does and verify file mode + persistence.
    store.write_server("remote", &auth).expect("write");
    #[cfg(unix)]
    assert_eq!(mode_of(store.path()), 0o600);
    let raw = std::fs::read_to_string(store.path()).expect("token file");
    assert!(!raw.contains("mcp-oauth.json"), "sanity");
    let _ = dir;

    // The manager reads the stored token, connects and exposes the tools.
    let config = server.config("remote");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(std::slice::from_ref(&config)).await;
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].is_connected(), "outcome: {outcomes:?}");
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized
    );
    let names: Vec<String> = manager
        .tools()
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    assert_eq!(names, vec!["remote_echo".to_owned()]);
    assert_eq!(
        server
            .with(|state| state.last_mcp_authorization.clone())
            .as_deref(),
        Some(format!("Bearer {}", auth.tokens.access_token).as_str())
    );
    let echoed = call_echo(&manager, workspace.path(), "hello oauth").await;
    assert_eq!(echoed, "echo:hello oauth");
    assert_eq!(server.with(|state| state.mcp_tool_calls), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn run_and_store_persists_and_reports_authorized() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let (opener, mut rx) = capturing_opener();
    let browser = tokio::spawn(async move {
        let url = rx.recv().await.expect("auth url");
        browser_follow(&url).await
    });
    let status = McpOAuthFlow::new("remote", server.mcp_url(), None, store.clone())
        .with_opener(opener)
        .with_timeout(Duration::from_secs(5))
        .run_and_store()
        .await
        .expect("sign in and store");
    assert_eq!(status.state, McpAuthState::Authorized);
    let outcome = browser.await.expect("browser");
    assert_eq!(outcome.authorize_status, 302);
    assert_eq!(outcome.callback_status, 200);
    assert!(outcome.callback_body.contains("Signed in"));
    // The callback page never contains a token or the authorization code.
    assert!(!outcome.callback_body.contains("at-"));
    assert!(!outcome.callback_body.contains("rt-"));
    assert!(!outcome.callback_body.contains("code-"));
    let stored = store.read_server("remote").expect("read").expect("stored");
    assert_eq!(stored.server_url, server.mcp_url());
}

#[tokio::test]
async fn scope_is_sent_on_authorize_exchange_and_refresh() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let config = config_with(|cfg| cfg.scope = Some("mcp:tools".to_owned()));
    let auth = run_flow(&server, &store, Some(config.clone()))
        .await
        .expect("flow");
    assert_eq!(auth.tokens.scope.as_deref(), Some("mcp:tools"));
    let (authorize_query, form) = server.with(|state| {
        (
            state.last_authorize_query.clone(),
            state.last_token_form.clone(),
        )
    });
    assert_eq!(
        authorize_query.get("scope").map(String::as_str),
        Some("mcp:tools")
    );
    // Token exchange scope comes from the authorization code grant; refresh
    // below asserts the refresh request carries it too.
    assert!(form.contains_key("code_verifier"));
    store.write_server("remote", &auth).expect("write");
    let mut expired = auth.clone();
    expired.tokens.expires_at = Some(opencode_core::now_millis() - 5_000);
    store
        .write_server("remote", &expired)
        .expect("write expired");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let refresh_form = server.with(|state| state.last_token_form.clone());
    assert_eq!(
        refresh_form.get("grant_type").map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(
        refresh_form.get("scope").map(String::as_str),
        Some("mcp:tools")
    );
    assert_eq!(
        refresh_form.get("resource").map(String::as_str),
        Some(server.mcp_url().as_str())
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn configured_client_credentials_skip_dcr_and_use_post_auth() {
    let server = MockServer::start().await;
    server.with(|state| {
        state.add_client("pre-client", Some("pre-secret"));
    });
    let (_dir, store) = temp_store();
    let config = config_with(|cfg| {
        cfg.client_id = Some("pre-client".to_owned());
        cfg.client_secret = Some("pre-secret".to_owned());
    });
    let auth = run_flow(&server, &store, Some(config.clone()))
        .await
        .expect("flow");
    assert_eq!(
        server.with(|state| state.registration_requests),
        0,
        "configured client must not DCR"
    );
    let form = server.with(|state| state.last_token_form.clone());
    assert_eq!(
        form.get("client_id").map(String::as_str),
        Some("pre-client")
    );
    assert_eq!(
        form.get("client_secret").map(String::as_str),
        Some("pre-secret")
    );
    assert_eq!(
        auth.client
            .as_ref()
            .and_then(|client| client.token_endpoint_auth_method.as_deref()),
        Some("client_secret_post")
    );
    // Refresh reuses the configured client credentials (not any stored DCR client).
    store.write_server("remote", &auth).expect("write");
    let mut expired = auth.clone();
    expired.tokens.expires_at = Some(opencode_core::now_millis() - 5_000);
    store
        .write_server("remote", &expired)
        .expect("write expired");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let refresh_form = server.with(|state| state.last_token_form.clone());
    assert_eq!(
        refresh_form.get("grant_type").map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(
        refresh_form.get("client_secret").map(String::as_str),
        Some("pre-secret")
    );
    assert_eq!(server.with(|state| state.registration_requests), 0);
    manager.shutdown().await;
}

#[tokio::test]
async fn configured_client_credentials_use_basic_auth_when_metadata_requires_it() {
    let server = MockServer::start().await;
    server.with(|state| {
        state.add_client("basic-client", Some("basic-secret"));
        state.token_auth_methods = vec!["client_secret_basic".to_owned()];
    });
    let (_dir, store) = temp_store();
    let config = config_with(|cfg| {
        cfg.client_id = Some("basic-client".to_owned());
        cfg.client_secret = Some("basic-secret".to_owned());
    });
    let auth = run_flow(&server, &store, Some(config))
        .await
        .expect("basic flow");
    let (auth_header, form) =
        server.with(|state| (state.last_token_auth.clone(), state.last_token_form.clone()));
    assert_eq!(
        auth_header.as_deref(),
        Some("Basic YmFzaWMtY2xpZW50OmJhc2ljLXNlY3JldA==")
    );
    assert!(
        !form.contains_key("client_secret"),
        "basic auth must not also post the secret"
    );
    assert!(auth.tokens.access_token.starts_with("at-"));
}

#[tokio::test]
async fn dcr_confidential_client_secret_is_used_for_exchange_and_refresh() {
    let server = MockServer::start().await;
    server.with(|state| state.dcr_requires_secret = true);
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    let secret = auth
        .client
        .as_ref()
        .and_then(|client| client.client_secret.clone())
        .expect("registered client secret");
    assert!(secret.starts_with("secret-"));
    assert_eq!(
        auth.client
            .as_ref()
            .and_then(|client| client.token_endpoint_auth_method.as_deref()),
        Some("client_secret_post")
    );
    let form = server.with(|state| state.last_token_form.clone());
    assert_eq!(
        form.get("client_secret").map(String::as_str),
        Some(secret.as_str())
    );
}

#[tokio::test]
async fn state_mismatch_callback_is_rejected_and_no_tokens_are_stored() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let error = run_flow_configured(&server, &store, None, None, true)
        .await
        .expect_err("tampered state");
    assert_eq!(error.kind(), OAuthErrorKind::StateMismatch);
    assert!(error.message().contains("state"), "{error}");
    assert!(store.read_server("remote").expect("read").is_none());
    assert_eq!(
        server.with(|state| state.exchange_requests),
        0,
        "no token exchange after state mismatch"
    );
}

#[tokio::test]
async fn denied_authorization_still_requires_the_original_state() {
    let server = MockServer::start().await;
    server.with(|state| state.deny_authorize = true);
    let (_dir, store) = temp_store();
    let error = run_flow_configured(&server, &store, None, None, true)
        .await
        .expect_err("a denial for a different sign-in");
    assert_eq!(error.kind(), OAuthErrorKind::StateMismatch);
    assert!(!error.message().contains("access_denied"));
    assert!(store.read_server("remote").expect("read").is_none());
    assert_eq!(server.with(|state| state.exchange_requests), 0);
}

#[test]
fn registration_errors_disclose_only_recognized_codes() {
    for description in ["", "  ", "\u{0002}", "client-secret-echo"] {
        let response = json!({
            "error":"invalid_redirect_uri", "error_description":description,
            "error_uri":"https://example.test/?token=sensitive-echo"
        });
        assert_eq!(
            registration_error_summary(&response),
            "invalid_redirect_uri"
        );
    }
    for response in [
        json!({"error":"client-secret-echo","error_description":"sensitive-echo"}),
        json!({"error_uri":"https://example.test/?token=sensitive-echo"}),
        json!({"error_description":"sensitive-echo"}),
        json!({"error":null}),
    ] {
        assert_eq!(
            registration_error_summary(&response),
            "the authorization server returned an error"
        );
    }
}

#[test]
fn callback_validates_opaque_state_and_rejects_ambiguous_results() {
    let parse = |query: &str| {
        let url = Url::parse(&format!("http://127.0.0.1/callback?{query}")).expect("test url");
        callback_code(&url, "a+b", CallbackIssuer::default())
    };
    assert_eq!(
        parse("x=1&state=a%2Bb&code=c%2Bde%26v%3D&x=2").expect("valid code"),
        "c+de&v="
    );
    for query in [
        "code=a",
        "state=&error=access_denied",
        "state=a+b&error=access_denied",
        "state=stale&state=a%2Bb&code=key",
        "state=a%2Bb&%73tate=a%2Bb&error=access_denied",
        "error=access_denied&error=other&state=stale",
    ] {
        let error = parse(query).expect_err(query);
        assert_eq!(error.kind(), OAuthErrorKind::StateMismatch, "{query}");
        assert!(!error.message().contains("access_denied"));
    }
    for query in [
        "code=a&code=b",
        "code=a&%63ode=a",
        "error=foo&error=bar",
        "error=access_denied&error_description=x&error_description=x",
        "error=access_denied&error_uri=x&error_uri=y",
        "code=a&error=access_denied",
        "error=foo&code=",
        "code=a&error_description=x",
        "code=a&error_uri=x",
        "error=",
        "error=%20",
        "error=%0A",
        "code=",
        "code=%0A",
        "code=%FF",
        "",
    ] {
        let error = parse(&format!("state=a%2Bb&{query}")).expect_err(query);
        assert_eq!(error.kind(), OAuthErrorKind::Authorization, "{query}");
        assert!(!error.message().contains("access_denied"));
    }
}

async fn raw_callback(request: String) -> (Result<Outcome, OAuthError>, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("loopback");
    let addr = listener.local_addr().expect("socket");
    let serve = async {
        let (stream, _) = listener.accept().await.expect("accept");
        handle_callback_connection(
            stream,
            DEFAULT_CALLBACK_PATH,
            "test-state",
            CallbackIssuer::default(),
        )
        .await
    };
    let browser = async {
        let mut socket = TcpStream::connect(addr).await.expect("connect");
        socket.write_all(request.as_bytes()).await.expect("request");
        socket.shutdown().await.expect("send EOF");
        let mut response = String::new();
        socket
            .read_to_string(&mut response)
            .await
            .expect("response");
        response
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(serve, browser)
    })
    .await
    .expect("loopback deadline")
}

#[tokio::test]
async fn callback_pages_never_echo_private_server_text() {
    for (code, description, shown) in [
        ("access_denied", "", "access_denied"),
        ("invalid_scope", "%00%0A", "invalid_scope"),
        (
            "temporarily_unavailable",
            "sensitive-echo",
            "temporarily_unavailable",
        ),
        ("sensitive-echo", "sensitive-echo", "declined"),
    ] {
        let (result, page) = raw_callback(format!(
            "GET /callback?state=test-state&error={code}&error_description={description}&error_uri=sensitive-echo HTTP/1.1\r\nHost: localhost\r\n\r\n"
        )).await;
        let Err(error) = result else {
            panic!("expected denial")
        };
        assert_eq!(error.kind(), OAuthErrorKind::Denied);
        assert!(page.starts_with("HTTP/1.1 200"));
        assert!(page.contains("Cache-Control: no-store"));
        assert!(page.contains("Referrer-Policy: no-referrer"));
        assert!(page.contains("Content-Security-Policy: default-src 'none'"));
        for content in [page.as_str(), error.message()] {
            assert!(content.contains(shown));
            assert!(!content.contains("sensitive-echo"));
            assert!(!content.contains("test-state"));
            assert!(!content.contains(": )"));
        }
    }
    let (result, page) = raw_callback(
        "GET /callback?state=test-state&error=access_denied&code=sensitive-echo HTTP/1.1\r\n\r\n"
            .to_owned(),
    )
    .await;
    assert!(matches!(result, Err(error) if error.kind() == OAuthErrorKind::Authorization));
    assert!(page.starts_with("HTTP/1.1 400"));
    assert!(!page.contains("sensitive-echo"));
    assert!(!page.contains("access_denied"));
}

#[tokio::test]
async fn callback_requires_a_complete_bounded_request_head() {
    let request = "GET /callback?state=test-state&code=real HTTP/1.1\r\nX-Pad: ";
    let (result, _) = raw_callback(request.to_owned()).await;
    assert!(matches!(result, Ok(Outcome::Ignored)));
    let padding = "x".repeat(MAX_CALLBACK_REQUEST_BYTES - request.len() - 4);
    let (result, page) = raw_callback(format!("{request}{padding}\r\n\r\n")).await;
    assert!(matches!(result, Ok(Outcome::Code(code)) if code == "real"));
    assert!(page.starts_with("HTTP/1.1 200"));
    let (result, page) = raw_callback(format!("{request}{padding}more")).await;
    assert!(matches!(result, Ok(Outcome::Ignored)));
    assert!(page.starts_with("HTTP/1.1 431"));
}

#[tokio::test]
async fn denied_authorization_renders_an_error_page_and_returns_a_clean_error() {
    let server = MockServer::start().await;
    server.with(|state| state.deny_authorize = true);
    let (_dir, store) = temp_store();
    let (opener, mut rx) = capturing_opener();
    let browser = tokio::spawn(async move {
        let url = rx.recv().await.expect("auth url");
        browser_follow(&url).await
    });
    let error = McpOAuthFlow::new("remote", server.mcp_url(), None, store.clone())
        .with_opener(opener)
        .with_timeout(Duration::from_secs(5))
        .run()
        .await
        .expect_err("denied");
    let outcome = browser.await.expect("browser");
    assert_eq!(error.kind(), OAuthErrorKind::Denied);
    assert!(error.message().contains("access_denied"), "{error}");
    assert!(
        error.message().contains("user denied the request"),
        "{error}"
    );
    assert_eq!(outcome.callback_status, 200);
    assert!(outcome.callback_body.contains("Sign-in failed"));
    assert!(outcome.callback_body.contains("access_denied"));
    assert!(store.read_server("remote").expect("read").is_none());
    assert_eq!(server.with(|state| state.exchange_requests), 0);
}

#[tokio::test]
async fn timeout_without_callback_closes_the_listener_and_reports_a_clean_error() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    // Capture the authorization URL but never follow it.
    let (opener, mut rx) = capturing_opener();
    let flow = McpOAuthFlow::new("remote", server.mcp_url(), None, store.clone())
        .with_opener(opener)
        .with_timeout(Duration::from_millis(250));
    let started = Instant::now();
    let error = flow.run().await.expect_err("timeout");
    let elapsed = started.elapsed();
    assert_eq!(error.kind(), OAuthErrorKind::Timeout);
    assert!(error.message().contains("timed out"), "{error}");
    assert!(elapsed < Duration::from_secs(3), "timeout took {elapsed:?}");
    let auth_url = rx.try_recv().expect("authorization url captured");
    let callback = Url::parse(
        auth_url
            .split("redirect_uri=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .map(percent_decode)
            .as_deref()
            .unwrap_or(""),
    )
    .expect("redirect uri");
    // The listener is closed after the timeout, so the callback port refuses connections.
    let connect = tokio::time::timeout(
        Duration::from_secs(2),
        TcpStream::connect((
            callback.host_str().unwrap_or("127.0.0.1"),
            callback.port().unwrap_or(0),
        )),
    )
    .await;
    assert!(
        !matches!(connect, Ok(Ok(_))),
        "loopback listener should be closed after timeout"
    );
    assert!(store.read_server("remote").expect("read").is_none());
}

#[tokio::test]
async fn browser_opener_failure_aborts_cleanly_before_authorization() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let opener: OAuthBrowserOpener = Arc::new(|_url: &str| {
        Err(OAuthError::new(
            OAuthErrorKind::Browser,
            "Could not open the system browser for OAuth sign-in: test failure",
        ))
    });
    let error = McpOAuthFlow::new("remote", server.mcp_url(), None, store.clone())
        .with_opener(opener)
        .run()
        .await
        .expect_err("opener failure");
    assert_eq!(error.kind(), OAuthErrorKind::Browser);
    assert!(
        error
            .message()
            .contains("Could not open the system browser"),
        "{error}"
    );
    assert_eq!(server.with(|state| state.authorize_requests), 0);
    assert!(store.read_server("remote").expect("read").is_none());
}

#[tokio::test]
async fn wrong_pkce_verifier_is_rejected_by_the_token_endpoint() {
    let server = MockServer::start().await;
    let http = oauth_http_client(Duration::from_secs(5)).expect("client");
    let discovery = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .expect("discover");
    let client = register_client(
        discovery
            .registration_endpoint
            .as_deref()
            .expect("registration"),
        "http://127.0.0.1:43210/callback",
        None,
        &discovery,
        &http,
    )
    .await
    .expect("register");
    // Mint a code bound to the challenge of one verifier.
    let (_verifier, challenge) = generate_pkce();
    let state = generate_state();
    let authorize = format!(
        "{}/authorize?response_type=code&client_id={}&redirect_uri=http%3A%2F%2F127.0.0.1%3A43210%2Fcallback&state={state}&code_challenge={challenge}&code_challenge_method=S256&resource=http%3A%2F%2F127.0.0.1%3A{}%2Fmcp",
        server.base,
        client.client_id,
        Url::parse(&server.base).expect("base").port().unwrap_or(80)
    );
    let browser = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let response = browser.get(&authorize).send().await.expect("authorize");
    assert_eq!(response.status().as_u16(), 302);
    let location = response
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .expect("location");
    let callback = Url::parse(&location).expect("callback");
    let code = callback
        .query_pairs()
        .find(|(key, _)| key == "code")
        .map(|(_, value)| value.into_owned())
        .expect("code");
    let wrong_verifier = generate_pkce().0;
    let error = exchange_code(
        &discovery,
        &client,
        "http://127.0.0.1:43210/callback",
        &code,
        &wrong_verifier,
        None,
        &http,
    )
    .await
    .expect_err("wrong verifier");
    assert!(
        matches!(
            error.kind(),
            OAuthErrorKind::Token | OAuthErrorKind::Rejected
        ),
        "{error:?}"
    );
    assert!(
        error.message().contains("PKCE verification failed"),
        "{error}"
    );
    assert!(
        !error.message().contains(&wrong_verifier),
        "verifier must never be echoed"
    );
    assert!(server.with(|state| state.last_token_form.contains_key("code_verifier")));
}

#[tokio::test]
async fn token_exchange_response_without_refresh_token_still_signs_in() {
    let server = MockServer::start().await;
    server.with(|state| state.issue_refresh = false);
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    assert!(auth.tokens.refresh_token.is_none());
    store.write_server("remote", &auth).expect("write");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized
    );
    manager.shutdown().await;
}

// ---------------------------------------------------------------------------
// Startup: 401 → needs_auth, refresh, refresh failure, oauth=false
// ---------------------------------------------------------------------------

#[tokio::test]
async fn protected_server_without_a_token_reports_needs_auth_and_skips_as_failed() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert_eq!(outcomes.len(), 1);
    match &outcomes[0] {
        crate::mcp::McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "remote");
            assert!(error.contains("requires OAuth sign-in"), "{error}");
            assert!(error.contains("Settings → MCP servers"), "{error}");
        }
        other => panic!("expected failed/needs_auth outcome, got {other:?}"),
    }
    assert_eq!(manager.auth_status("remote").state, McpAuthState::NeedsAuth);
    assert!(manager
        .auth_status("remote")
        .message
        .as_deref()
        .is_some_and(|message| message.contains("Sign in")));
    assert!(manager.tools().is_empty());
    assert!(server.with(|state| state.mcp_unauthorized) >= 1);
    assert!(
        store.read_server("remote").expect("read").is_none(),
        "probing must not create tokens"
    );
}

#[tokio::test]
async fn oauth_false_disables_oauth_and_keeps_the_plain_401_failure() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let mut config = server.config("remote");
    config.oauth = Some(McpOAuthSetting::Enabled(false));
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[config]).await;
    match &outcomes[0] {
        crate::mcp::McpServerOutcome::Failed { error, .. } => {
            assert!(error.contains("HTTP 401"), "{error}");
            assert!(error.contains("configured `headers`"), "{error}");
            assert!(
                !error.contains("OAuth sign-in"),
                "oauth=false must not advertise sign-in: {error}"
            );
        }
        other => panic!("expected plain 401 failure, got {other:?}"),
    }
    assert_eq!(manager.auth_status("remote").state, McpAuthState::None);
}

#[tokio::test]
async fn plain_http_server_without_auth_connects_and_reports_none() {
    let server = MockServer::start().await;
    server.with(|state| state.require_auth = false);
    let (_dir, store) = temp_store();
    let workspace = TempDir::new().expect("workspace");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    assert_eq!(manager.auth_status("remote").state, McpAuthState::None);
    assert_eq!(
        call_echo(&manager, workspace.path(), "open").await,
        "echo:open"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn startup_with_an_expired_access_token_refreshes_silently_and_persists() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let workspace = TempDir::new().expect("workspace");
    let auth = run_flow(&server, &store, None).await.expect("flow");
    let old_access = auth.tokens.access_token.clone();
    let old_refresh = auth.tokens.refresh_token.clone().expect("refresh token");
    let mut expired = auth.clone();
    expired.tokens.expires_at = Some(opencode_core::now_millis() - 60_000);
    store
        .write_server("remote", &expired)
        .expect("seed expired");
    let refresh_before = server.with(|state| state.refresh_requests);

    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(
        outcomes[0].is_connected(),
        "expired token should refresh: {outcomes:?}"
    );
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized
    );
    let refresh_after = server.with(|state| state.refresh_requests);
    assert_eq!(
        refresh_after,
        refresh_before + 1,
        "exactly one silent refresh"
    );
    let form = server.with(|state| state.last_token_form.clone());
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(
        form.get("refresh_token").map(String::as_str),
        Some(old_refresh.as_str())
    );
    let updated = store.read_server("remote").expect("read").expect("entry");
    assert_ne!(updated.tokens.access_token, old_access);
    assert!(updated
        .tokens
        .expires_at
        .is_some_and(|at| at > opencode_core::now_millis()));
    assert_ne!(
        updated.tokens.refresh_token.as_deref(),
        Some(old_refresh.as_str()),
        "rotated refresh token must be persisted"
    );
    assert_eq!(
        server
            .with(|state| state.last_mcp_authorization.clone())
            .as_deref(),
        Some(format!("Bearer {}", updated.tokens.access_token).as_str())
    );
    assert_eq!(
        call_echo(&manager, workspace.path(), "refreshed").await,
        "echo:refreshed"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn refresh_rejection_marks_needs_auth_and_deletes_dead_tokens() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    let mut dead = auth.clone();
    dead.tokens.expires_at = Some(opencode_core::now_millis() - 60_000);
    dead.tokens.refresh_token = Some("rt-revoked".to_owned());
    store.write_server("remote", &dead).expect("seed dead");
    server.with(|state| state.reject_refresh = true);

    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    match &outcomes[0] {
        crate::mcp::McpServerOutcome::Failed { error, .. } => {
            assert!(error.contains("was rejected"), "{error}");
            assert!(error.contains("Sign in again"), "{error}");
            assert!(
                !error.contains("rt-revoked"),
                "refresh token leaked into error: {error}"
            );
            assert!(
                !error.contains("at-"),
                "access token leaked into error: {error}"
            );
        }
        other => panic!("expected failed outcome, got {other:?}"),
    }
    assert_eq!(manager.auth_status("remote").state, McpAuthState::NeedsAuth);
    assert!(manager.tools().is_empty());
    assert!(
        store.read_server("remote").expect("read").is_none(),
        "a rejected refresh token must be removed"
    );
}

#[tokio::test]
async fn transient_refresh_failure_marks_needs_auth_but_keeps_tokens_for_retry() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    let mut expired = auth.clone();
    expired.tokens.expires_at = Some(opencode_core::now_millis() - 60_000);
    store
        .write_server("remote", &expired)
        .expect("seed expired");
    server.with(|state| state.refresh_server_error = true);

    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    match &outcomes[0] {
        crate::mcp::McpServerOutcome::Failed { error, .. } => {
            assert!(error.contains("Could not refresh"), "{error}");
            assert!(error.to_lowercase().contains("sign in again"), "{error}");
        }
        other => panic!("expected failed outcome, got {other:?}"),
    }
    assert_eq!(manager.auth_status("remote").state, McpAuthState::NeedsAuth);
    assert!(
        store.read_server("remote").expect("read").is_some(),
        "transient failures keep tokens"
    );

    // The server recovers: the next connect refreshes successfully.
    server.with(|state| state.refresh_server_error = false);
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn expired_token_without_refresh_token_requires_a_new_sign_in() {
    let server = MockServer::start().await;
    server.with(|state| state.issue_refresh = false);
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    let mut expired = auth.clone();
    expired.tokens.expires_at = Some(opencode_core::now_millis() - 60_000);
    store
        .write_server("remote", &expired)
        .expect("seed expired");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    match &outcomes[0] {
        crate::mcp::McpServerOutcome::Failed { error, .. } => {
            assert!(error.contains("expired or was revoked"), "{error}");
        }
        other => panic!("expected failed outcome, got {other:?}"),
    }
    assert_eq!(manager.auth_status("remote").state, McpAuthState::NeedsAuth);
    assert_eq!(
        server.with(|state| state.refresh_requests),
        0,
        "nothing to refresh with"
    );
}

#[tokio::test]
async fn sign_out_removes_tokens_and_the_next_connect_requires_sign_in() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    store.write_server("remote", &auth).expect("write");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    manager.shutdown().await;

    assert!(store.remove_server("remote").expect("sign out"));
    assert!(store.read_server("remote").expect("read").is_none());
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(!outcomes[0].is_connected());
    assert_eq!(manager.auth_status("remote").state, McpAuthState::NeedsAuth);
}

#[tokio::test]
async fn tokens_are_not_sent_after_the_server_url_changes() {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    store.write_server("remote", &auth).expect("write");
    let other_auth_before = other.with(|state| state.mcp_unauthorized);
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[other.config("remote")]).await;
    assert!(!outcomes[0].is_connected());
    assert_eq!(manager.auth_status("remote").state, McpAuthState::NeedsAuth);
    // The old bearer token was never presented to the new origin.
    assert_eq!(
        other.with(|state| state.last_mcp_authorization.clone()),
        None
    );
    assert!(other.with(|state| state.mcp_unauthorized) > other_auth_before);
    // The old server's credential is untouched.
    assert!(store.read_server("remote").expect("read").is_some());
}

// ---------------------------------------------------------------------------
// Mid-session: 401 → refresh → retry once; concurrency; 404 re-init
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mid_session_401_refreshes_once_and_retries_the_original_tool_call() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let workspace = TempDir::new().expect("workspace");
    let auth = run_flow(&server, &store, None).await.expect("flow");
    store.write_server("remote", &auth).expect("write");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    assert_eq!(
        call_echo(&manager, workspace.path(), "before").await,
        "echo:before"
    );
    let refresh_before = server.with(|state| state.refresh_requests);
    let unauthorized_before = server.with(|state| state.mcp_unauthorized);
    let calls_before = server.with(|state| state.mcp_tool_calls);
    let old_access = auth.tokens.access_token.clone();

    // Invalidate the access token server-side: the next request gets a 401.
    server.with(|state| state.invalidate_access_tokens());
    let echoed = call_echo(&manager, workspace.path(), "after-401").await;
    assert_eq!(echoed, "echo:after-401");
    let (refresh_after, unauthorized_after, calls_after, form, last_auth) = server.with(|state| {
        (
            state.refresh_requests,
            state.mcp_unauthorized,
            state.mcp_tool_calls,
            state.last_token_form.clone(),
            state.last_mcp_authorization.clone(),
        )
    });
    assert_eq!(
        unauthorized_after,
        unauthorized_before + 1,
        "exactly one 401"
    );
    assert_eq!(refresh_after, refresh_before + 1, "exactly one refresh");
    assert_eq!(
        calls_after,
        calls_before + 1,
        "the tool call reached the server once"
    );
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(
        form.get("refresh_token").map(String::as_str),
        auth.tokens.refresh_token.as_deref()
    );
    assert_ne!(
        last_auth.as_deref(),
        Some(format!("Bearer {old_access}").as_str())
    );
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized
    );
    let updated = store.read_server("remote").expect("read").expect("entry");
    assert_ne!(updated.tokens.access_token, old_access);
    manager.shutdown().await;
}

#[tokio::test]
async fn concurrent_401s_share_a_single_refresh_and_all_retries_succeed() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let workspace = TempDir::new().expect("workspace");
    let auth = run_flow(&server, &store, None).await.expect("flow");
    store.write_server("remote", &auth).expect("write");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let refresh_before = server.with(|state| state.refresh_requests);
    server.with(|state| state.invalidate_access_tokens());
    let (first, second) = tokio::join!(
        call_echo(&manager, workspace.path(), "one"),
        call_echo(&manager, workspace.path(), "two")
    );
    assert_eq!(first, "echo:one");
    assert_eq!(second, "echo:two");
    let refresh_after = server.with(|state| state.refresh_requests);
    assert_eq!(
        refresh_after,
        refresh_before + 1,
        "concurrent 401s must share one refresh"
    );
    assert_eq!(server.with(|state| state.mcp_tool_calls), 2);
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn refresh_failure_after_401_marks_needs_auth_without_tokens_leaking() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let workspace = TempDir::new().expect("workspace");
    let auth = run_flow(&server, &store, None).await.expect("flow");
    store.write_server("remote", &auth).expect("write");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    // Invalidate the access token AND make refresh reject the grant.
    server.with(|state| {
        state.invalidate_access_tokens();
        state.reject_refresh = true;
    });
    let tool = echo_tool(&manager);
    let context = tool_context(workspace.path());
    let error = tool
        .execute(json!({ "text": "should fail" }), &context)
        .await
        .expect_err("refresh rejected");
    let message = error.to_string();
    assert!(
        message.contains("rejected") || message.contains("sign-in"),
        "{message}"
    );
    assert!(
        !message.contains(&auth.tokens.access_token),
        "access token leaked into tool error: {message}"
    );
    if let Some(refresh) = auth.tokens.refresh_token.as_deref() {
        assert!(
            !message.contains(refresh),
            "refresh token leaked into tool error: {message}"
        );
    }
    assert_eq!(manager.auth_status("remote").state, McpAuthState::NeedsAuth);
    assert!(store.read_server("remote").expect("read").is_none());
    manager.shutdown().await;
}

#[tokio::test]
async fn session_expiry_404_still_reinitializes_with_the_bearer_token() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let workspace = TempDir::new().expect("workspace");
    let auth = run_flow(&server, &store, None).await.expect("flow");
    store.write_server("remote", &auth).expect("write");
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let unauthorized_before = server.with(|state| state.mcp_unauthorized);
    server.with(|state| state.expire_session_once = true);
    let echoed = call_echo(&manager, workspace.path(), "after-404").await;
    assert_eq!(echoed, "echo:after-404");
    assert_eq!(
        server.with(|state| state.mcp_unauthorized),
        unauthorized_before,
        "re-initialization must carry the bearer token"
    );
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn oauth_error_messages_never_echo_tokens_or_client_secrets() {
    let server = MockServer::start().await;
    server.with(|state| {
        state.add_client("cid", Some("super-secret-value"));
        state.fail_registration = true;
    });
    let (_dir, store) = temp_store();
    let config = config_with(|cfg| {
        cfg.client_id = Some("cid".to_owned());
        cfg.client_secret = Some("super-secret-value".to_owned());
    });
    let auth = run_flow(&server, &store, Some(config)).await.expect("flow");
    assert!(auth.tokens.access_token.starts_with("at-"));
    // The token file legitimately holds the secrets (0600), but no error string
    // or registry status may.
    let mut expired = auth.clone();
    expired.tokens.expires_at = Some(opencode_core::now_millis() - 60_000);
    expired.tokens.refresh_token = Some("rt-leak-check".to_owned());
    store.write_server("remote", &expired).expect("seed");
    server.with(|state| state.reject_refresh = true);
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[server.config("remote")]).await;
    let outcome_text = format!("{outcomes:?}");
    let status_text = format!("{:?}", manager.auth_status("remote"));
    let file = std::fs::read_to_string(store.path()).unwrap_or_default();
    for secret in ["super-secret-value", "rt-leak-check", "at-"] {
        assert!(
            !outcome_text.contains(secret),
            "outcome leaked `{secret}`: {outcome_text}"
        );
        assert!(
            !status_text.contains(secret),
            "status leaked `{secret}`: {status_text}"
        );
    }
    // Sign-in (not the error path) wrote the DCR client id/secrets; the
    // rejected-refresh path removes the entry, so the dead tokens are gone.
    assert!(file.is_empty() || !file.contains("rt-leak-check"));
}

#[test]
fn debug_output_redacts_client_secrets_and_tokens() {
    use crate::mcp::{McpOAuthConfig, McpOAuthSetting};

    let config = McpOAuthConfig {
        client_id: Some("cid".to_owned()),
        client_secret: Some("config-secret-value".to_owned()),
        ..McpOAuthConfig::default()
    };
    let config_debug = format!("{config:?}");
    assert!(
        !config_debug.contains("config-secret-value"),
        "{config_debug}"
    );
    assert!(config_debug.contains("<redacted>"), "{config_debug}");
    let setting = McpOAuthSetting::Config(config);
    assert!(!format!("{setting:?}").contains("config-secret-value"));

    let client = StoredOAuthClient {
        client_id: "cid".to_owned(),
        client_secret: Some("dcr-secret-value".to_owned()),
        redirect_uris: vec!["http://127.0.0.1:43210/callback".to_owned()],
        token_endpoint_auth_method: Some("client_secret_post".to_owned()),
    };
    let tokens = StoredTokens {
        access_token: "at-debug-secret".to_owned(),
        refresh_token: Some("rt-debug-secret".to_owned()),
        token_type: Some("Bearer".to_owned()),
        scope: None,
        expires_at: None,
    };
    let auth = StoredServerAuth {
        server_url: "http://127.0.0.1:1/mcp".to_owned(),
        resource: None,
        tokens,
        client: Some(client),
        discovery: None,
        updated_at: 0,
    };
    let debug = format!("{auth:?}");
    for secret in ["at-debug-secret", "rt-debug-secret", "dcr-secret-value"] {
        assert!(!debug.contains(secret), "debug leaked `{secret}`: {debug}");
    }
    assert!(debug.contains("<redacted>"), "{debug}");
}

#[tokio::test]
async fn valid_stored_token_on_an_unreachable_server_stays_authorized() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.expect("flow");
    store.write_server("remote", &auth).expect("write");
    let url = server.mcp_url();
    // Stop the mock: the token is still valid on disk, but connecting fails
    // with a transport error (not an auth error).
    drop(server);
    let config = McpServerConfig::streamable_http("remote", url.clone());
    let manager = McpManager::with_timeout(Duration::from_secs(3)).with_oauth_store(store.clone());
    let outcomes = manager.connect_all(&[config]).await;
    assert!(!outcomes[0].is_connected());
    assert_eq!(
        manager.auth_status("remote").state,
        McpAuthState::Authorized,
        "a non-auth failure with valid stored tokens keeps authorized (Reconnect/Sign out)"
    );
    // Signing out then clears the state on the next connect.
    assert!(store.remove_server("remote").expect("sign out"));
    let manager = McpManager::with_timeout(Duration::from_secs(3)).with_oauth_store(store.clone());
    let outcomes = manager
        .connect_all(&[McpServerConfig::streamable_http("remote", url)])
        .await;
    assert!(!outcomes[0].is_connected());
    assert_eq!(manager.auth_status("remote").state, McpAuthState::None);
}

// ---------------------------------------------------------------------------
// T87: RFC 7009 token revocation on sign-out
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RevocationRecord {
    method: String,
    target: String,
    form: BTreeMap<String, String>,
    authorization: Option<String>,
}

struct RevocationMock {
    endpoint: String,
    requests: Arc<Mutex<Vec<RevocationRecord>>>,
    handle: JoinHandle<()>,
}

impl RevocationMock {
    async fn start(status: u16, delay: Option<Duration>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind revocation mock");
        let port = listener.local_addr().expect("revocation mock addr").port();
        let requests: Arc<Mutex<Vec<RevocationRecord>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let Some(request) = read_request(&mut stream).await else {
                        return;
                    };
                    let form = parse_form(&request.body);
                    let authorization = request.headers.get("authorization").cloned();
                    recorded
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(RevocationRecord {
                            method: request.method,
                            target: request.target,
                            form,
                            authorization,
                        });
                    if let Some(delay) = delay {
                        tokio::time::sleep(delay).await;
                    }
                    let body = if status == 200 {
                        "{}"
                    } else {
                        r#"{"error":"invalid_token"}"#
                    };
                    write_mock_response(
                        &mut stream,
                        status,
                        if status == 200 { "OK" } else { "Bad Request" },
                        &[("Content-Type", "application/json".to_owned())],
                        body.as_bytes(),
                    )
                    .await;
                });
            }
        });
        Self {
            endpoint: format!("http://127.0.0.1:{port}/revoke"),
            requests,
            handle,
        }
    }

    fn recorded(&self) -> Vec<RevocationRecord> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Drop for RevocationMock {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn revocation_auth(
    revocation_endpoint: Option<&str>,
    refresh: Option<&str>,
    client: Option<StoredOAuthClient>,
) -> StoredServerAuth {
    StoredServerAuth {
        server_url: "http://127.0.0.1:9/mcp".to_owned(),
        resource: None,
        tokens: StoredTokens {
            access_token: "at-secret-123".to_owned(),
            refresh_token: refresh.map(str::to_owned),
            token_type: Some("Bearer".to_owned()),
            scope: None,
            expires_at: None,
        },
        client,
        discovery: Some(StoredDiscovery {
            authorization_endpoint: "http://127.0.0.1:9/authorize".to_owned(),
            token_endpoint: "http://127.0.0.1:9/token".to_owned(),
            registration_endpoint: None,
            revocation_endpoint: revocation_endpoint.map(str::to_owned),
            issuer: None,
            resource: None,
        }),
        updated_at: 0,
    }
}

#[tokio::test]
async fn revocation_posts_refresh_token_with_hint_and_public_client_id() {
    let mock = RevocationMock::start(200, None).await;
    let auth = revocation_auth(
        Some(&mock.endpoint),
        Some("rt-secret-456"),
        Some(StoredOAuthClient {
            client_id: "client-1".to_owned(),
            client_secret: None,
            redirect_uris: Vec::new(),
            token_endpoint_auth_method: Some("none".to_owned()),
        }),
    );
    let outcome = revoke_stored_tokens("remote", &auth, Duration::from_secs(3)).await;
    assert_eq!(
        outcome,
        RevocationOutcome {
            attempted: true,
            revoked: true,
            message: None
        }
    );
    let recorded = mock.recorded();
    assert_eq!(recorded.len(), 1, "exactly one RFC 7009 POST");
    let record = &recorded[0];
    let (form, authorization) = (&record.form, &record.authorization);
    assert_eq!(record.method, "POST");
    assert_eq!(record.target, "/revoke");
    assert_eq!(form.get("token").map(String::as_str), Some("rt-secret-456"));
    assert_eq!(
        form.get("token_type_hint").map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(form.get("client_id").map(String::as_str), Some("client-1"));
    assert!(
        !form.contains_key("client_secret"),
        "public client must not send a client secret"
    );
    assert!(authorization.is_none());

    // Debug output and messages never echo the token or client material.
    let debug = format!("{outcome:?}");
    assert!(!debug.contains("rt-secret-456") && !debug.contains("at-secret-123"));
    assert!(!debug.to_ascii_lowercase().contains("secret-"));
}

#[tokio::test]
async fn revocation_uses_access_token_without_refresh_and_basic_or_post_client_auth() {
    // Basic client authentication (confidential client, access-token fallback).
    let mock = RevocationMock::start(200, None).await;
    let basic = revocation_auth(
        Some(&mock.endpoint),
        None,
        Some(StoredOAuthClient {
            client_id: "client-1".to_owned(),
            client_secret: Some("client-secret".to_owned()),
            redirect_uris: Vec::new(),
            token_endpoint_auth_method: Some("client_secret_basic".to_owned()),
        }),
    );
    let outcome = revoke_stored_tokens("remote", &basic, Duration::from_secs(3)).await;
    assert!(outcome.attempted && outcome.revoked, "{outcome:?}");
    let recorded = mock.recorded();
    assert_eq!(recorded.len(), 1);
    let (form, authorization) = (&recorded[0].form, &recorded[0].authorization);
    assert_eq!(form.get("token").map(String::as_str), Some("at-secret-123"));
    assert_eq!(
        form.get("token_type_hint").map(String::as_str),
        Some("access_token")
    );
    assert!(!form.contains_key("client_secret"));
    assert_eq!(
        authorization.as_deref(),
        Some(format!("Basic {}", base64_standard(b"client-1:client-secret")).as_str())
    );
    let debug = format!("{outcome:?}");
    assert!(!debug.contains("at-secret-123") && !debug.contains("client-secret"));

    // client_secret_post client authentication.
    let mock = RevocationMock::start(200, None).await;
    let post = revocation_auth(
        Some(&mock.endpoint),
        Some("rt-secret-456"),
        Some(StoredOAuthClient {
            client_id: "client-2".to_owned(),
            client_secret: Some("post-secret".to_owned()),
            redirect_uris: Vec::new(),
            token_endpoint_auth_method: Some("client_secret_post".to_owned()),
        }),
    );
    let outcome = revoke_stored_tokens("remote", &post, Duration::from_secs(3)).await;
    assert!(outcome.attempted && outcome.revoked, "{outcome:?}");
    let recorded = mock.recorded();
    let (form, authorization) = (&recorded[0].form, &recorded[0].authorization);
    assert_eq!(form.get("token").map(String::as_str), Some("rt-secret-456"));
    assert_eq!(form.get("client_id").map(String::as_str), Some("client-2"));
    assert_eq!(
        form.get("client_secret").map(String::as_str),
        Some("post-secret")
    );
    assert!(authorization.is_none());
}

#[tokio::test]
async fn revocation_failure_and_timeout_keep_messages_clean_and_secret_free() {
    // Non-2xx answer: reported, never fatal, body never echoed.
    let mock = RevocationMock::start(400, None).await;
    let auth = revocation_auth(
        Some(&mock.endpoint),
        Some("rt-secret-456"),
        Some(StoredOAuthClient {
            client_id: "client-1".to_owned(),
            client_secret: None,
            redirect_uris: Vec::new(),
            token_endpoint_auth_method: Some("none".to_owned()),
        }),
    );
    let outcome = revoke_stored_tokens("remote", &auth, Duration::from_secs(3)).await;
    assert!(outcome.attempted);
    assert!(!outcome.revoked);
    let message = outcome.message.expect("clean failure detail");
    assert!(message.contains("HTTP 400"), "{message}");
    assert!(!message.contains("rt-secret-456") && !message.contains("at-secret-123"));
    assert_eq!(mock.recorded().len(), 1);

    // Timeout: one bounded attempt, no retry.
    let slow = RevocationMock::start(200, Some(Duration::from_millis(400))).await;
    let auth = revocation_auth(Some(&slow.endpoint), Some("rt-secret-456"), None);
    let started = Instant::now();
    let outcome = revoke_stored_tokens("remote", &auth, Duration::from_millis(100)).await;
    assert!(
        started.elapsed() < Duration::from_millis(380),
        "timeout must bound the request"
    );
    assert!(outcome.attempted);
    assert!(!outcome.revoked);
    let message = outcome.message.expect("timeout detail");
    assert!(message.contains("timed out"), "{message}");
    assert!(!message.contains("rt-secret-456") && !message.contains("at-secret-123"));
    assert_eq!(slow.recorded().len(), 1, "never retries revocation");
}

#[tokio::test]
async fn revocation_without_endpoint_is_local_only_and_unsafe_endpoints_are_skipped() {
    let no_endpoint = revocation_auth(None, Some("rt-secret-456"), None);
    let outcome = revoke_stored_tokens("remote", &no_endpoint, Duration::from_secs(3)).await;
    assert_eq!(outcome, RevocationOutcome::local_only());
    assert!(!outcome.attempted);

    let missing_discovery = StoredServerAuth {
        server_url: "http://127.0.0.1:9/mcp".to_owned(),
        resource: None,
        tokens: StoredTokens {
            access_token: "at-secret-123".to_owned(),
            refresh_token: Some("rt-secret-456".to_owned()),
            token_type: None,
            scope: None,
            expires_at: None,
        },
        client: None,
        discovery: None,
        updated_at: 0,
    };
    let outcome = revoke_stored_tokens("remote", &missing_discovery, Duration::from_secs(3)).await;
    assert_eq!(outcome, RevocationOutcome::local_only());

    // A non-loopback plain-HTTP (or otherwise invalid) revocation endpoint is never contacted.
    for unsafe_endpoint in [
        "http://example.com/revoke",
        "not-a-url",
        "https://user:pw@example.com/revoke",
    ] {
        let auth = revocation_auth(Some(unsafe_endpoint), Some("rt-secret-456"), None);
        let outcome = revoke_stored_tokens("remote", &auth, Duration::from_secs(3)).await;
        assert!(!outcome.attempted, "{unsafe_endpoint}");
        assert!(!outcome.revoked);
        let message = outcome.message.unwrap_or_default();
        assert!(
            message.contains("not a safe URL"),
            "{unsafe_endpoint}: {message}"
        );
        assert!(!message.contains("rt-secret-456"));
    }
}

fn for_refresh(server: &MockServer, store: &OAuthTokenStore) -> HttpOAuth {
    HttpOAuth::new(
        "remote",
        &server.mcp_url(),
        None,
        store.clone(),
        Arc::default(),
        Arc::default(),
    )
    .expect("oauth")
}

#[tokio::test]
async fn refresh_without_scope_is_one_retry_of_the_same_grant_and_resource() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let config = config_with(|cfg| cfg.scope = Some("mcp:tools".to_owned()));
    let mut auth = run_flow(&server, &store, Some(config))
        .await
        .expect("sign in");
    auth.tokens.expires_at = Some(now_millis() - 1);
    store.write_server("remote", &auth).unwrap();
    server.with(|s| {
        s.refresh_failures
            .push_back(json!({"error":"invalid_scope","error_description":"omit scope"}))
    });
    let access = for_refresh(&server, &store)
        .access_token()
        .await
        .unwrap()
        .unwrap();
    let saved = store.read_server("remote").unwrap().unwrap();
    assert_eq!(saved.tokens.access_token, access);
    assert_ne!(saved.tokens.refresh_token, auth.tokens.refresh_token);
    assert_eq!(saved.tokens.scope, auth.tokens.scope);
    server.with(|s| {
        assert_eq!(s.refresh_requests, 2);
        assert!(!s.last_token_form.contains_key("scope"));
        assert_eq!(s.last_token_form.get("resource"), auth.resource.as_ref());
        assert_eq!(
            s.last_token_form.get("refresh_token"),
            auth.tokens.refresh_token.as_ref()
        );
        assert!(s.last_token_form.contains_key("client_id") || s.last_token_auth.is_some());
    });
}

#[tokio::test]
async fn scoped_retry_is_bounded_and_never_accepts_an_expanded_scope() {
    for broaden in [true, false] {
        let server = MockServer::start().await;
        let (_dir, store) = temp_store();
        let config = config_with(|cfg| cfg.scope = Some("mcp:tools".to_owned()));
        let mut auth = run_flow(&server, &store, Some(config)).await.unwrap();
        auth.tokens.expires_at = Some(now_millis() - 1);
        store.write_server("remote", &auth).unwrap();
        server.with(|s| {
            s.refresh_failures
                .push_back(json!({"code":"invalid_scope"}));
            if broaden {
                s.granted_refresh_scope = Some("mcp:tools additional".into());
            } else {
                s.refresh_failures.push_back(
                    json!({"error":"invalid_scope","error_description":"sensitive-echo"}),
                );
            }
        });
        let error = for_refresh(&server, &store)
            .access_token()
            .await
            .expect_err("no implicit privileges");
        assert!(!error.is_rejected());
        assert!(!error.message().contains("sensitive-echo"));
        assert_eq!(server.with(|s| s.refresh_requests), 2);
        assert_eq!(store.read_server("remote").unwrap(), Some(auth));
    }
}

#[tokio::test]
async fn misnamed_refusal_keeps_a_usable_token_until_the_resource_rejects_it() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let mut auth = run_flow(&server, &store, None).await.unwrap();
    auth.tokens.expires_at = Some(now_millis() + REFRESH_LEEWAY_MS - 1);
    store.write_server("remote", &auth).unwrap();
    server.with(|s| {
        for _ in 0..2 {
            s.refresh_failures
                .push_back(json!({"code":"invalid_grant","description":"sensitive-echo"}));
        }
    });
    let oauth = for_refresh(&server, &store);
    for _ in 0..2 {
        assert_eq!(
            oauth.access_token().await.unwrap().as_deref(),
            Some(auth.tokens.access_token.as_str())
        );
    }
    assert_eq!(server.with(|s| s.refresh_requests), 1);
    assert_eq!(store.read_server("remote").unwrap().as_ref(), Some(&auth));
    let error = oauth
        .refresh_after_unauthorized(Some(&auth.tokens.access_token), None)
        .await
        .unwrap_err();
    assert!(error.is_rejected());
    assert!(!error.message().contains("sensitive-echo"));
    assert_eq!(server.with(|s| s.refresh_requests), 2);
    assert!(store.read_server("remote").unwrap().is_none());
}

#[tokio::test]
async fn early_expiry_without_refresh_token_still_uses_remaining_time() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let mut auth = run_flow(&server, &store, None).await.unwrap();
    auth.tokens.expires_at = Some(now_millis() + REFRESH_LEEWAY_MS - 1);
    auth.tokens.refresh_token = None;
    store.write_server("remote", &auth).unwrap();
    let oauth = for_refresh(&server, &store);
    assert_eq!(
        oauth.access_token().await.unwrap(),
        Some(auth.tokens.access_token.clone())
    );
    assert!(oauth
        .refresh_after_unauthorized(Some(&auth.tokens.access_token), None)
        .await
        .is_err());
    assert!(store.read_server("remote").unwrap().is_none());
    assert_eq!(server.with(|s| s.refresh_requests), 0);
}

#[tokio::test]
async fn stale_refresh_outcomes_cannot_remove_replace_or_revive_another_sign_in() {
    for (reject, sign_out) in [(false, false), (true, false), (false, true), (true, true)] {
        let server = MockServer::start().await;
        let (_dir, store) = temp_store();
        let other = OAuthTokenStore::new(store.path());
        let mut old = run_flow(&server, &store, None).await.unwrap();
        old.tokens.expires_at = Some(now_millis() - 1);
        store.write_server("remote", &old).unwrap();
        let oauth = for_refresh(&server, &store);
        // Model the snapshot taken before awaiting the token response. The
        // user can switch accounts or sign out in an independent window.
        let next = if sign_out {
            assert!(other.remove_server("remote").unwrap());
            None
        } else {
            let next = run_flow(&server, &other, None).await.unwrap();
            other.write_server("remote", &next).unwrap();
            Some(next)
        };
        server.with(|s| s.reject_refresh = reject);
        let error = oauth
            .refresh_locked(&mut old, None, true)
            .await
            .expect_err("stale");
        assert!(error.message().contains("sign-in changed"));
        assert_eq!(store.read_server("remote").unwrap(), next);
    }
}

#[tokio::test]
async fn legacy_delete_carries_the_last_successful_session_bearer_without_refreshing() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.unwrap();
    store.write_server("remote", &auth).unwrap();
    let manager = McpManager::with_timeout(Duration::from_secs(5)).with_oauth_store(store.clone());
    let mut config = server.config("remote");
    config.protocol = Some(McpProtocol::Legacy);
    manager.connect(&config).await.unwrap();
    let mut other = auth.clone();
    other.tokens.access_token = "different-sign-in".to_owned();
    other.tokens.expires_at = Some(now_millis() - 1);
    store.write_server("remote", &other).unwrap();
    manager.shutdown().await;
    server.with(|s| {
        assert_eq!(s.refresh_requests, 0);
        assert_eq!(
            s.delete_authorization,
            Some(format!("Bearer {}", auth.tokens.access_token))
        );
    });
    assert_eq!(store.read_server("remote").unwrap(), Some(other));
}

#[test]
fn token_diagnostics_ignore_untrusted_text_and_prioritize_standard_errors() {
    let body = json!({"error":"temporarily_unavailable","code":"invalid_grant","error_description":"sensitive-echo"});
    assert_eq!(token_error_summary(&body), "temporarily_unavailable");
    assert!(!token_error_summary(&json!({"error":"sensitive-echo"})).contains("sensitive-echo"));
}

#[tokio::test]
async fn issuer_guard_binds_success_and_denial_before_any_exchange() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    for (required, issuer, denied, allowed) in [
        (false, Some(server.base.clone()), false, true),
        (true, Some(server.base.clone()), false, true),
        (true, None, false, false),
        (false, Some(String::new()), false, false),
        (false, Some(format!("{}/", server.base)), false, false),
        (true, Some(server.base.to_uppercase()), false, false),
        (
            false,
            Some("https://private-issuer.invalid".to_owned()),
            true,
            false,
        ),
    ] {
        let before = server.with(|s| {
            s.require_callback_issuer = required;
            s.callback_issuer = issuer;
            s.deny_authorize = denied;
            s.exchange_requests
        });
        let result = run_flow(&server, &store, None).await;
        if allowed {
            assert!(result.is_ok());
        } else {
            let err = result.unwrap_err();
            assert_eq!(err.kind(), OAuthErrorKind::Authorization);
            assert!(err.message().contains("issuer"));
            assert!(!err.message().contains("private-issuer"));
            assert!(!err.message().contains("access_denied"));
        }
        assert_eq!(
            server.with(|s| s.exchange_requests),
            before + u64::from(allowed)
        );
        assert!(store.read_server("remote").unwrap().is_none());
    }
}

#[tokio::test]
async fn issuer_guard_requires_metadata_to_match_the_advertised_authority() {
    let server = MockServer::start().await;
    let http = oauth_http_client(Duration::from_secs(5)).unwrap();
    for issuer in [
        format!("{}/", server.base),
        format!("{}?tenant=a", server.base),
        "https://private-issuer.invalid".into(),
    ] {
        server.with(|s| s.metadata_issuer = Some(issuer));
        let error = discover(&server.mcp_url(), None, &http, None, None)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), OAuthErrorKind::Discovery);
        assert!(!error.message().contains("private-issuer"));
    }
    assert_eq!(
        server.with(|s| s.registration_requests + s.token_requests),
        0
    );
}

#[tokio::test]
async fn issuer_guard_early_client_rejection_keeps_usable_access_and_retires_dynamic_client() {
    for reason in ["invalid_client", "unauthorized_client"] {
        let server = MockServer::start().await;
        let (_dir, store) = temp_store();
        let mut issued = run_flow(&server, &store, None).await.unwrap();
        let original_id = issued.client.as_ref().unwrap().client_id.clone();
        issued.tokens.expires_at = Some(now_millis() + REFRESH_LEEWAY_MS - 1);
        store.write_server("remote", &issued).unwrap();
        server.with(|s| {
            s.refresh_failures
                .push_back(json!({"error":reason,"error_description":"private"}))
        });
        for _ in 0..2 {
            let fresh = for_refresh(&server, &store);
            assert_eq!(
                fresh.access_token().await.unwrap().as_ref(),
                Some(&issued.tokens.access_token)
            );
        }
        let remaining = store.read_server("remote").unwrap().unwrap();
        assert!(remaining.client.is_none());
        assert!(remaining.tokens.refresh_token.is_none());
        assert_eq!(remaining.tokens.expires_at, issued.tokens.expires_at);
        assert_eq!(
            server.with(|s| (s.refresh_requests, s.registration_requests)),
            (1, 1)
        );
        let next = run_flow(&server, &store, None).await.unwrap();
        assert_ne!(next.client.unwrap().client_id, original_id);
        assert_eq!(server.with(|s| s.registration_requests), 2);
        // The interactive flow has not been committed by its owner.
        assert_eq!(store.read_server("remote").unwrap(), Some(remaining));
    }
}

#[test]
fn issuer_guard_form_decodes_once_and_never_normalizes_a_callback_identifier() {
    let parse = |suffix: &str| {
        let url = Url::parse(&format!(
            "http://127.0.0.1/callback?state=ok&code=c{suffix}"
        ))
        .unwrap();
        callback_code(
            &url,
            "ok",
            CallbackIssuer {
                expected: Some("https://a.example:443/a%2Fb"),
                required: true,
            },
        )
    };
    assert_eq!(
        parse("&iss=https%3A%2F%2Fa.example%3A443%2Fa%252Fb").unwrap(),
        "c"
    );
    for suffix in [
        "&iss=https://a.example:443/a%2Fb",
        "&iss=https://a.example/a%252Fb",
        "&iss=https://a.example:443/a%252fb",
        "&iss=https://a.example:443/a%252Fb&iss=https://a.example:443/a%252Fb",
        "&iss=other&iss=https://a.example:443/a%252Fb",
    ] {
        assert_eq!(
            parse(suffix).unwrap_err().kind(),
            OAuthErrorKind::Authorization
        );
    }
}

#[tokio::test]
async fn issuer_guard_registration_reuse_is_bound_to_issuer_endpoints_resource_and_redirect() {
    let server = MockServer::start().await;
    server.with(|s| s.dcr_requires_secret = true);
    let (_dir, store) = temp_store();
    let auth = run_flow(&server, &store, None).await.unwrap();
    let http = oauth_http_client(Duration::from_secs(5)).unwrap();
    let discovery = discover(&server.mcp_url(), None, &http, None, None)
        .await
        .unwrap();
    let client = auth.client.as_ref().unwrap();
    let redirect = &client.redirect_uris[0];
    assert!(client.client_secret.is_some());
    assert_eq!(auth.registered_client(&discovery, redirect), Some(client));
    assert!(auth
        .registered_client(&discovery, &format!("{redirect}/"))
        .is_none());
    for selector in 0..5 {
        let mut other = discovery.clone();
        match selector {
            0 => other.issuer = None,
            1 => other.issuer.as_mut().unwrap().push('/'),
            2 => other.token_endpoint.push('/'),
            3 => other.authorization_endpoint.push('/'),
            _ => other.resource.push('/'),
        }
        assert!(auth.registered_client(&other, redirect).is_none());
    }
}

#[tokio::test]
async fn issuer_guard_rejected_client_cannot_replace_a_concurrent_login() {
    let server = MockServer::start().await;
    let (_dir, store) = temp_store();
    let mut old = run_flow(&server, &store, None).await.unwrap();
    old.tokens.expires_at = Some(now_millis() + REFRESH_LEEWAY_MS - 1);
    store.write_server("remote", &old).unwrap();
    let next = run_flow(&server, &store, None).await.unwrap();
    store.write_server("remote", &next).unwrap();
    server.with(|s| {
        s.refresh_failures
            .push_back(json!({"error":"invalid_client"}))
    });
    let error = for_refresh(&server, &store)
        .refresh_locked(&mut old, None, false)
        .await
        .unwrap_err();
    assert!(error.message().contains("sign-in changed"));
    assert_eq!(store.read_server("remote").unwrap(), Some(next));
}

#[tokio::test]
async fn required_revocation_accepts_only_http_ok_and_keeps_the_best_effort_policy_separate() {
    for (status, legacy) in [
        (200, true),
        (202, true),
        (204, true),
        (302, false),
        (500, false),
    ] {
        let remote = RevocationMock::start(status, None).await;
        let auth = revocation_auth(Some(&remote.endpoint), Some("fixture-refresh"), None);
        let timeout = Duration::from_secs(3);
        let required = revoke_stored_tokens_confirmed("remote", &auth, timeout).await;
        assert!(required.attempted);
        assert_eq!(required.revoked, status == 200);
        assert_eq!(required.message.is_some(), status != 200);
        let usual = revoke_stored_tokens("remote", &auth, timeout).await;
        assert!(usual.attempted);
        assert_eq!(usual.revoked, legacy);
        assert_eq!(remote.recorded().len(), 2);
    }
}

#[tokio::test]
async fn revocation_decides_from_headers_even_while_the_server_holds_the_body_open() {
    for strict in [true, false] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let endpoint = format!("http://{}/revoke", listener.local_addr().unwrap());
        let auth = revocation_auth(Some(&endpoint), Some("fixture-refresh"), None);
        let (release, wait) = tokio::sync::oneshot::channel();
        let reply = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_request(&mut stream).await.unwrap();
            assert_eq!(request.method, "POST");
            assert_eq!(request.target, "/revoke");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 512\r\n\r\n")
                .await
                .unwrap();
            wait.await.unwrap();
        });
        let timeout = Duration::from_secs(3);
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            if strict {
                revoke_stored_tokens_confirmed("remote", &auth, timeout).await
            } else {
                revoke_stored_tokens("remote", &auth, timeout).await
            }
        })
        .await;
        release.send(()).unwrap();
        reply.await.unwrap();
        let outcome = result.unwrap();
        assert!(outcome.attempted && outcome.revoked && outcome.message.is_none());
    }
}
