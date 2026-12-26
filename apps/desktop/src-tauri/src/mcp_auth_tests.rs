//! Desktop MCP OAuth end-to-end tests (T67).
//!
//! One loopback axum server plays an OAuth 2.1 authorization server
//! (`/.well-known/oauth-protected-resource*`, `/.well-known/oauth-authorization-server`,
//! `/register` DCR, `/authorize` → 302 to the loopback callback, `/token` with
//! `authorization_code` + `refresh_token` grants) **and** the protected
//! Streamable HTTP MCP endpoint (`401` + `WWW-Authenticate` without a valid
//! bearer, `initialize`, `tools/list`, `tools/call` echo).
//!
//! The browser is simulated by an injected opener that captures the
//! authorization URL; the test follows `/authorize` → callback itself. The
//! real `AppRuntime` + mock Tauri IPC bridge drive `upsert_mcp_server`,
//! `get_settings_overview`, `mcp_auth_status`, `start_mcp_oauth`,
//! `retry_mcp_auth`, `sign_out_mcp`, `set_mcp_server_enabled` and
//! `delete_mcp_server`, with `mcp-auth-changed` events recorded in memory.
//!
//! The platform data-home variable points at the fixture for the duration of each
//! test (serialized by [`ENV_LOCK`]) so the production default token path
//! (`<data_dir>/mcp-oauth.json`) lands inside the temp lab, never the real
//! home directory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Form, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use opencode_integrations::mcp::{McpAuthState, OAuthBrowserOpener, OAuthError, OAuthTokenStore};
use serde_json::{json, Value};
use tauri::test::mock_builder;
use tauri::{Manager, WebviewWindowBuilder};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;

use crate::bridge::{EventSink, TauriEventSink};
use crate::mcp_auth::{McpAuthChangedEvent, McpAuthEventSink};
use crate::tests::{invoke_ipc, mock_context_with_updater_plugin, WorkspaceFixture};
use crate::AppRuntime;

const WAIT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Loopback mock: OAuth authorization server + protected MCP endpoint
// ---------------------------------------------------------------------------

type MockHandle = Arc<Mutex<MockOAuthState>>;

#[derive(Clone)]
struct MockCode {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scope: Option<String>,
}

struct MockOAuthState {
    base: String,
    clients: HashMap<String, Option<String>>,
    codes: HashMap<String, MockCode>,
    access: HashSet<String>,
    refresh: HashMap<String, String>,
    next: u64,
    require_auth: bool,
    challenge: String,
    registration_requests: u32,
    exchange_requests: u32,
    refresh_requests: u32,
    mcp_unauthorized: u32,
    mcp_tool_calls: u32,
    last_authorize: BTreeMap<String, String>,
    last_token_form: BTreeMap<String, String>,
    last_mcp_auth: Option<String>,
    // T87: RFC 7009 revocation endpoint state.
    revocation_requests: u32,
    last_revocation_form: BTreeMap<String, String>,
    last_revocation_auth: Option<String>,
    revocation_status: u16,
    revocation_delay_ms: u64,
    reconnect_gate: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
    discovery_gate: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
    revocation_gate: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
}

impl MockOAuthState {
    fn new(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            clients: HashMap::new(),
            codes: HashMap::new(),
            access: HashSet::new(),
            refresh: HashMap::new(),
            next: 1,
            require_auth: true,
            challenge: format!("Bearer error=\"invalid_token\", resource_metadata=\"{base}/.well-known/oauth-protected-resource\""),
            registration_requests: 0,
            exchange_requests: 0,
            refresh_requests: 0,
            mcp_unauthorized: 0,
            mcp_tool_calls: 0,
            last_authorize: BTreeMap::new(),
            last_token_form: BTreeMap::new(),
            last_mcp_auth: None,
            revocation_requests: 0,
            last_revocation_form: BTreeMap::new(),
            last_revocation_auth: None,
            revocation_status: 200,
            revocation_delay_ms: 0,
            reconnect_gate: None,
            discovery_gate: None,
            revocation_gate: None,
        }
    }

    fn new_id(&mut self, prefix: &str) -> String {
        let id = format!("{prefix}-{}", self.next);
        self.next += 1;
        id
    }
}

struct MockOAuthMcp {
    base: String,
    state: MockHandle,
    handle: JoinHandle<()>,
}

impl MockOAuthMcp {
    async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock");
        let port = listener.local_addr().expect("mock addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let state: MockHandle = Arc::new(Mutex::new(MockOAuthState::new(&base)));
        let app = Router::new()
            .route(
                "/.well-known/oauth-protected-resource",
                get(protected_metadata),
            )
            .route(
                "/.well-known/oauth-protected-resource/mcp",
                get(protected_metadata),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(authorization_server_metadata),
            )
            .route("/register", post(register))
            .route("/authorize", get(authorize))
            .route("/token", post(token))
            .route("/revoke", post(revoke))
            .route("/mcp", post(mcp).delete(mcp_delete))
            .with_state(Arc::clone(&state));
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base,
            state,
            handle,
        }
    }

    fn mcp_url(&self) -> String {
        format!("{}/mcp", self.base)
    }

    fn with<R>(&self, f: impl FnOnce(&mut MockOAuthState) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard)
    }
}

impl Drop for MockOAuthMcp {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn protected_metadata(State(state): State<MockHandle>) -> Json<Value> {
    let base = state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .base
        .clone();
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": ["mcp:tools"],
        "bearer_methods_supported": ["header"],
    }))
}

async fn authorization_server_metadata(State(state): State<MockHandle>) -> Json<Value> {
    let gate = state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .discovery_gate
        .take();
    if let Some((arrived, wait)) = gate {
        let _ = arrived.send(());
        let _ = wait.await;
    }
    let base = state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .base
        .clone();
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "revocation_endpoint": format!("{base}/revoke"),
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
        "scopes_supported": ["mcp:tools"],
    }))
}

async fn register(State(state): State<MockHandle>, Json(body): Json<Value>) -> Response {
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
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.registration_requests += 1;
    let client_id = guard.new_id("dcr");
    guard.clients.insert(client_id.clone(), None);
    drop(guard);
    (
        StatusCode::CREATED,
        Json(json!({
            "client_id": client_id,
            "redirect_uris": redirect_uris,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        })),
    )
        .into_response()
}

async fn authorize(
    State(state): State<MockHandle>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.last_authorize = query.clone();
    let client_id = query.get("client_id").cloned().unwrap_or_default();
    let redirect_uri = query.get("redirect_uri").cloned().unwrap_or_default();
    let state_value = query.get("state").cloned().unwrap_or_default();
    let challenge = query.get("code_challenge").cloned().unwrap_or_default();
    let valid = guard.clients.contains_key(&client_id)
        && redirect_uri.starts_with("http://127.0.0.1:")
        && query.get("response_type").map(String::as_str) == Some("code")
        && query.get("code_challenge_method").map(String::as_str) == Some("S256")
        && !challenge.is_empty()
        && !state_value.is_empty();
    if !valid {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_request"})),
        )
            .into_response();
    }
    let code = guard.new_id("code");
    guard.codes.insert(
        code.clone(),
        MockCode {
            client_id,
            redirect_uri: redirect_uri.clone(),
            challenge,
            scope: query.get("scope").cloned(),
        },
    );
    drop(guard);
    let location = format!("{redirect_uri}?code={code}&state={state_value}");
    let mut response = StatusCode::FOUND.into_response();
    if let Ok(value) = HeaderValue::from_str(&location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

async fn token(
    State(state): State<MockHandle>,
    Form(form): Form<BTreeMap<String, String>>,
) -> Response {
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.last_token_form = form.clone();
    let grant_type = form.get("grant_type").cloned().unwrap_or_default();
    let client_id = form.get("client_id").cloned().unwrap_or_default();
    let client_ok = guard.clients.contains_key(&client_id);
    match grant_type.as_str() {
        "authorization_code" => {
            guard.exchange_requests += 1;
            let code_value = form.get("code").cloned().unwrap_or_default();
            let Some(code) = guard.codes.remove(&code_value) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": "invalid_grant", "error_description": "unknown code"})),
                )
                    .into_response();
            };
            let verifier = form.get("code_verifier").cloned().unwrap_or_default();
            let secret = form.get("client_secret").cloned();
            let expected_secret = guard.clients.get(&client_id).cloned().flatten();
            let client_valid = client_ok
                && code.client_id == client_id
                && code.redirect_uri == form.get("redirect_uri").cloned().unwrap_or_default()
                && expected_secret.as_deref() == secret.as_deref();
            // PKCE S256 is verified deterministically in the integrations tests;
            // here the verifier must be present and the authorized challenge is
            // recorded for assertions.
            if !client_valid || verifier.len() < 43 || code.challenge.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": "invalid_grant", "error_description": "invalid grant"})),
                )
                    .into_response();
            }
            let access_token = guard.new_id("at");
            let refresh_token = guard.new_id("rt");
            guard.access.insert(access_token.clone());
            guard
                .refresh
                .insert(refresh_token.clone(), client_id.clone());
            let scope = code.scope.clone();
            drop(guard);
            Json(json!({
                "access_token": access_token,
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": refresh_token,
                "scope": scope,
            }))
            .into_response()
        }
        "refresh_token" => {
            guard.refresh_requests += 1;
            let refresh_value = form.get("refresh_token").cloned().unwrap_or_default();
            let owner = guard.refresh.get(&refresh_value).cloned();
            let expected_secret = guard.clients.get(&client_id).cloned().flatten();
            let secret = form.get("client_secret").cloned();
            if owner.as_deref() != Some(client_id.as_str())
                || expected_secret.as_deref() != secret.as_deref()
            {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({"error": "invalid_grant", "error_description": "refresh rejected"}),
                    ),
                )
                    .into_response();
            }
            let access_token = guard.new_id("at");
            guard.access.insert(access_token.clone());
            drop(guard);
            Json(json!({
                "access_token": access_token,
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": refresh_value,
            }))
            .into_response()
        }
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "unsupported_grant_type"})),
        )
            .into_response(),
    }
}

/// T87: RFC 7009 revocation endpoint. Records the form + client auth (never logged) and answers
/// the configured status after an optional delay so tests can exercise success, non-2xx and
/// timeout without touching real servers.
async fn revoke(
    State(state): State<MockHandle>,
    headers: HeaderMap,
    Form(form): Form<BTreeMap<String, String>>,
) -> Response {
    let (status, delay, gate) = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.revocation_requests += 1;
        guard.last_revocation_form = form;
        guard.last_revocation_auth = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        (
            guard.revocation_status,
            guard.revocation_delay_ms,
            guard.revocation_gate.take(),
        )
    };
    if let Some((arrived, resume)) = gate {
        let _ = arrived.send(());
        let _ = resume.await;
    }
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if code.is_success() {
        (code, Json(json!({}))).into_response()
    } else {
        (code, Json(json!({"error": "invalid_token"}))).into_response()
    }
}

async fn mcp_delete() -> StatusCode {
    StatusCode::OK
}

async fn mcp(
    State(state): State<MockHandle>,
    headers: HeaderMap,
    Json(message): Json<Value>,
) -> Response {
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let id = message.get("id").cloned();
    let challenge = {
        let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.last_mcp_auth = authorization.clone();
        if guard.require_auth {
            let bearer = authorization
                .as_deref()
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::to_owned);
            let valid = bearer
                .as_deref()
                .is_some_and(|token| guard.access.contains(token));
            if valid {
                None
            } else {
                guard.mcp_unauthorized += 1;
                Some(guard.challenge.clone())
            }
        } else {
            None
        }
    };
    if let Some(challenge) = challenge {
        let mut response = (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        )
            .into_response();
        if let Ok(value) = HeaderValue::from_str(&challenge) {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
        }
        return response;
    }
    let Some(id) = id else {
        return StatusCode::ACCEPTED.into_response();
    };
    match method.as_str() {
        "initialize" => {
            let gate = state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .reconnect_gate
                .take();
            if let Some((arrived, wait)) = gate {
                let _ = arrived.send(());
                let _ = wait.await;
            }
            let mut response = Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "mock-oauth-mcp", "version": "0.1.0"}
                }
            }))
            .into_response();
            response
                .headers_mut()
                .insert("mcp-session-id", HeaderValue::from_static("mock-session"));
            response
        }
        "tools/list" => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [{
                    "name": "echo",
                    "description": "Echo text",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"text": {"type": "string"}},
                        "required": ["text"]
                    }
                }]
            }
        }))
        .into_response(),
        "tools/call" => {
            let text = message
                .get("params")
                .and_then(|params| params.get("arguments"))
                .and_then(|arguments| arguments.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .mcp_tool_calls += 1;
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{"type": "text", "text": format!("echo:{text}")}],
                    "isError": false
                }
            }))
            .into_response()
        }
        _ => Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": "method not found"}
        }))
        .into_response(),
    }
}

// ---------------------------------------------------------------------------
// Test harness: recording auth sink, injected opener, XDG data-home guard
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingMcpAuthSink {
    events: Mutex<Vec<McpAuthChangedEvent>>,
}

impl RecordingMcpAuthSink {
    fn events(&self) -> Vec<McpAuthChangedEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn wait_for(
        &self,
        what: &str,
        predicate: impl Fn(&McpAuthChangedEvent) -> bool,
        timeout: Duration,
    ) -> McpAuthChangedEvent {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(found) = {
                self.events
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .iter()
                    .find(|event| predicate(event))
                    .cloned()
            } {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for mcp-auth-changed ({what}); saw {:?}",
                self.events()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl McpAuthEventSink for RecordingMcpAuthSink {
    fn changed(&self, event: &McpAuthChangedEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
    }
}

// Match ConfigPaths::from_env, including the Windows data root.
#[cfg(windows)]
const DATA_HOME: &str = "LOCALAPPDATA";
#[cfg(not(windows))]
const DATA_HOME: &str = "XDG_DATA_HOME";

/// Sets the platform data root for one test and restores it on drop. OAuth tests are
/// serialized by [`ENV_LOCK`] because the variable is process-global.
struct DataHomeGuard {
    previous: Option<std::ffi::OsString>,
}

impl DataHomeGuard {
    fn set(path: &Path) -> Self {
        let previous = std::env::var_os(DATA_HOME);
        std::env::set_var(DATA_HOME, path);
        Self { previous }
    }
}

impl Drop for DataHomeGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var(DATA_HOME, value),
            None => std::env::remove_var(DATA_HOME),
        }
    }
}

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Opener that fails the first time (when `fail_first` was armed) and then
/// captures the authorization URL on a channel for the test to follow.
fn test_opener(
    fail_first: Arc<AtomicBool>,
    tx: UnboundedSender<String>,
    error_message: &'static str,
) -> OAuthBrowserOpener {
    Arc::new(move |url: &str| {
        if fail_first.swap(false, Ordering::SeqCst) {
            return Err(OAuthError::browser(error_message));
        }
        let _ = tx.send(url.to_owned());
        Ok(())
    })
}

struct Lab {
    fixture: WorkspaceFixture,
    _app: tauri::App<tauri::test::MockRuntime>,
    runtime: Arc<AppRuntime>,
    webview: tauri::WebviewWindow<tauri::test::MockRuntime>,
    auth_sink: Arc<RecordingMcpAuthSink>,
    opener_rx: UnboundedReceiver<String>,
    fail_first: Arc<AtomicBool>,
    mock: MockOAuthMcp,
    _env: DataHomeGuard,
}

async fn start_lab() -> Lab {
    let mock = MockOAuthMcp::start().await;
    let fixture = WorkspaceFixture::new("http://127.0.0.1:9");
    let data_home = fixture
        .paths()
        .data_dir
        .parent()
        .expect("data dir parent")
        .to_path_buf();
    let env = DataHomeGuard::set(&data_home);
    // Fail before starting the runtime if an environment or platform change
    // would cause the mock flow to touch credentials outside the private lab.
    assert_eq!(
        opencode_integrations::mcp::oauth::default_store_path(),
        Some(fixture.paths().data_dir.join("mcp-oauth.json")),
        "OAuth token storage must be isolated in the fixture"
    );
    let (tx, opener_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let fail_first = Arc::new(AtomicBool::new(false));
    let opener = test_opener(Arc::clone(&fail_first), tx, "simulated browser failure");
    let auth_sink = Arc::new(RecordingMcpAuthSink::default());
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let event_sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(
        fixture
            .options()
            .with_mcp_auth_sink(auth_sink.clone() as Arc<dyn McpAuthEventSink>)
            .with_oauth_opener(opener),
        event_sink,
    )
    .await;
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");
    Lab {
        fixture,
        _app: app,
        runtime,
        webview,
        auth_sink,
        opener_rx,
        fail_first,
        mock,
        _env: env,
    }
}

impl Lab {
    /// The production default token-store path inside this lab.
    fn token_file(&self) -> std::path::PathBuf {
        self.fixture.paths().data_dir.join("mcp-oauth.json")
    }

    fn reviewed(&self, command: &str) -> Result<Value, Value> {
        let revision = self.auth_row(&self.overview(), "remote")["auth_revision"]
            .as_str()
            .expect("reviewed HTTP registration")
            .to_owned();
        invoke_ipc(
            &self.webview,
            command,
            json!({"server": "remote", "revision":revision}),
        )
    }

    fn overview(&self) -> Value {
        invoke_ipc(&self.webview, "get_settings_overview", json!({}))
            .expect("get_settings_overview IPC")
    }

    fn auth_row<'a>(&self, overview: &'a Value, name: &str) -> &'a Value {
        overview["mcp_servers"]
            .as_array()
            .expect("mcp rows")
            .iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("missing MCP row `{name}`"))
    }

    /// Receive the captured authorization URL, follow `/authorize` → loopback
    /// callback like a browser would, and return the callback HTML.
    async fn follow_current_authorization(&mut self) -> String {
        let url = self.authorization_url().await;
        self.follow_authorization(url).await
    }

    async fn authorization_url(&mut self) -> String {
        tokio::time::timeout(WAIT, self.opener_rx.recv())
            .await
            .expect("authorization URL timeout")
            .expect("authorization URL channel closed")
    }

    async fn follow_authorization(&self, url: String) -> String {
        assert!(
            url.starts_with(&format!("{}/authorize?", self.mock.base)),
            "unexpected authorization URL: {url}"
        );
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("browser client");
        let authorize = client.get(&url).send().await.expect("authorize GET");
        assert_eq!(authorize.status().as_u16(), 302, "authorize redirects");
        let location = authorize
            .headers()
            .get("location")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .expect("authorize Location");
        assert!(location.starts_with("http://127.0.0.1:"), "{location}");
        let callback = client.get(&location).send().await.expect("callback GET");
        let status = callback.status().as_u16();
        let body = callback.text().await.unwrap_or_default();
        assert_eq!(status, 200, "callback status; body: {body}");
        assert!(body.contains("Signed in"), "callback body: {body}");
        body
    }

    /// `upsert_mcp_server` an HTTP server with an `oauth` block.
    fn add_server(&self, name: &str, oauth: Value) -> Value {
        invoke_ipc(
            &self.webview,
            "upsert_mcp_server",
            json!({"input": {
                "name": name,
                "transport": "http",
                "url": self.mock.mcp_url(),
                "enabled": true,
                "oauth": oauth,
            }}),
        )
        .expect("upsert_mcp_server IPC")
    }

    fn token_store_json(&self) -> Option<Value> {
        std::fs::read_to_string(self.token_file())
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    }
}

async fn wait_for_overview(lab: &Lab, what: &str, predicate: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let overview = lab.overview();
        if predicate(&overview) {
            return overview;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for overview ({what}): {overview}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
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
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_ipc_sign_in_reconnects_tools_and_sign_out() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    // Pre-registered client credentials from the config (no DCR).
    lab.mock.with(|state| {
        state.clients.insert(
            "pre-client".to_owned(),
            Some("client-secret-value".to_owned()),
        )
    });

    // --- add the server via IPC with write-only OAuth credentials -----------
    let overview = lab.add_server(
        "remote",
        json!({
            "auto": true,
            "clientId": "pre-client",
            "clientSecret": "client-secret-value",
            "scope": "mcp:tools",
        }),
    );
    let row = lab.auth_row(&overview, "remote");
    assert_eq!(row["transport"], "http");
    assert_eq!(row["connected"], false);
    assert_eq!(
        row["auth"], "needs_auth",
        "401 → needs_auth, not a fatal error"
    );
    let message = row["auth_message"].as_str().unwrap_or("");
    assert!(message.contains("Sign in"), "{message}");
    assert_eq!(row["oauth"]["enabled"], true);
    assert_eq!(row["oauth"]["configured"], true);
    assert_eq!(row["oauth"]["client_id"], "pre-client");
    assert_eq!(row["oauth"]["has_client_secret"], true);
    assert_eq!(row["oauth"]["scope"], "mcp:tools");
    assert_eq!(row["tool_count"], 0);
    // The secret is write-only: never in the overview wire, only in the config.
    let overview_wire = overview.to_string();
    assert!(
        !overview_wire.contains("client-secret-value"),
        "overview leaked the OAuth client secret: {overview_wire}"
    );
    assert!(
        overview_wire.contains("pre-client"),
        "client id is not a secret"
    );
    let config_text =
        std::fs::read_to_string(&lab.fixture.paths().global_config).expect("global config");
    assert!(config_text.contains("client_secret = \"client-secret-value\""));
    assert!(!config_text.contains("access_token") && !config_text.contains("rt-"));
    assert!(
        !lab.runtime
            .active_tool_names()
            .await
            .iter()
            .any(|name| name == "remote_echo"),
        "tools are absent while the server needs sign-in"
    );
    let status = invoke_ipc(&lab.webview, "mcp_auth_status", json!({"server": "remote"}))
        .expect("mcp_auth_status IPC");
    assert_eq!(status["auth"], "needs_auth");
    assert!(status["auth_message"]
        .as_str()
        .unwrap_or("")
        .contains("Sign in"));
    assert_eq!(
        status.as_object().expect("status object").len(),
        2,
        "auth status wire is exactly {{auth, auth_message}}"
    );

    // Clean validation errors (no fake sign-in for non-OAuth/unknown servers).
    let unknown = invoke_ipc(&lab.webview, "mcp_auth_status", json!({"server": "ghost"}))
        .expect_err("unknown server status");
    assert!(
        unknown.as_str().unwrap_or("").contains("not found"),
        "{unknown}"
    );
    let unknown_start = invoke_ipc(&lab.webview, "start_mcp_oauth", json!({"server": "ghost"}))
        .expect_err("unknown server sign-in");
    assert!(
        unknown_start.as_str().unwrap_or("").contains("not found"),
        "{unknown_start}"
    );
    let sign_out_stdio = invoke_ipc(&lab.webview, "sign_out_mcp", json!({"server": "ghost"}))
        .expect_err("unknown server sign-out");
    assert!(
        sign_out_stdio.as_str().unwrap_or("").contains("not found"),
        "{sign_out_stdio}"
    );

    // --- start the flow: returns pending immediately, then emits events ------
    let pending = lab
        .reviewed("start_mcp_oauth")
        .expect("start_mcp_oauth IPC");
    assert_eq!(pending["auth"], "pending");
    let pending_event = lab
        .auth_sink
        .wait_for(
            "pending",
            |event| event.server == "remote" && event.auth == McpAuthState::Pending,
            WAIT,
        )
        .await;
    assert!(pending_event.auth_message.is_some());
    // A second start while pending is idempotent (no second browser step).
    let again = lab
        .reviewed("start_mcp_oauth")
        .expect("second start while pending");
    assert_eq!(again["auth"], "pending");

    let callback_body = lab.follow_current_authorization().await;
    let authorized = lab
        .auth_sink
        .wait_for(
            "authorized",
            |event| event.server == "remote" && event.auth == McpAuthState::Authorized,
            WAIT,
        )
        .await;
    assert!(authorized.auth_message.is_none());
    assert!(!callback_body.contains("at-") && !callback_body.contains("rt-"));

    // --- signed in: tokens persisted 0600, runtime reconnected, tools live ---
    let overview = wait_for_overview(&lab, "authorized + connected", |overview| {
        let row = &overview["mcp_servers"][0];
        row["name"] == "remote" && row["auth"] == "authorized" && row["connected"] == true
    })
    .await;
    let row = lab.auth_row(&overview, "remote");
    assert_eq!(row["auth"], "authorized");
    assert_eq!(row["connected"], true);
    assert_eq!(row["tool_count"], 1);
    assert_eq!(row["oauth"]["has_client_secret"], true);
    assert!(
        lab.runtime
            .active_tool_names()
            .await
            .iter()
            .any(|name| name == "remote_echo"),
        "signed-in server's tools are live without restarting the app"
    );
    let status = invoke_ipc(&lab.webview, "mcp_auth_status", json!({"server": "remote"}))
        .expect("mcp_auth_status after sign-in");
    assert_eq!(status["auth"], "authorized");

    let token_path = lab.token_file();
    assert!(
        token_path.exists(),
        "token file written at the platform data dir"
    );
    #[cfg(unix)]
    assert_eq!(mode_of(&token_path), 0o600, "token file is 0600");
    let store = lab.token_store_json().expect("token store json");
    let access_token = store["servers"]["remote"]["tokens"]["access_token"]
        .as_str()
        .expect("stored access token")
        .to_owned();
    let refresh_token = store["servers"]["remote"]["tokens"]["refresh_token"]
        .as_str()
        .expect("stored refresh token")
        .to_owned();
    assert!(access_token.starts_with("at-"));
    assert!(refresh_token.starts_with("rt-"));
    assert_eq!(
        store["servers"]["remote"]["client"]["client_id"], "pre-client",
        "configured client credentials are reused"
    );
    assert_eq!(
        lab.mock.with(|state| state.registration_requests),
        0,
        "configured client id skips dynamic registration"
    );
    // Scope + PKCE S256 + resource on the authorization request; client secret
    // stayed out of the browser URL.
    let authorize_query = lab.mock.with(|state| state.last_authorize.clone());
    assert_eq!(
        authorize_query.get("scope").map(String::as_str),
        Some("mcp:tools")
    );
    assert_eq!(
        authorize_query
            .get("code_challenge_method")
            .map(String::as_str),
        Some("S256")
    );
    assert_eq!(
        authorize_query.get("resource").map(String::as_str),
        Some(lab.mock.mcp_url().as_str())
    );
    assert!(!authorize_query
        .values()
        .any(|value| value.contains("client-secret-value")));
    // No token / secret ever reached the frontend wire or event payloads.
    let overview_wire = overview.to_string();
    let events_wire = format!("{:?}", lab.auth_sink.events());
    for secret in [
        access_token.as_str(),
        refresh_token.as_str(),
        "client-secret-value",
    ] {
        assert!(
            !overview_wire.contains(secret),
            "overview leaked `{secret}`"
        );
        assert!(!events_wire.contains(secret), "events leaked `{secret}`");
    }
    let status_wire = status.to_string();
    assert!(!status_wire.contains(&access_token));

    // --- sign out: tokens removed, runtime reconnected, tools gone -----------
    let signed_out = lab.reviewed("sign_out_mcp").expect("sign_out_mcp IPC");
    let row = lab.auth_row(&signed_out, "remote");
    assert_eq!(row["auth"], "needs_auth", "signed out → needs_auth");
    assert_eq!(row["connected"], false);
    assert_eq!(row["tool_count"], 0);
    assert!(
        !token_path.exists(),
        "sign-out deletes the token file when empty"
    );
    // T87: sign-out revoked at the authorization server's RFC 7009 endpoint first: the refresh
    // token + hint + public client id, never a token/secret on the event/overview wire.
    let (revocations, revocation_form, revocation_auth) = lab.mock.with(|state| {
        (
            state.revocation_requests,
            state.last_revocation_form.clone(),
            state.last_revocation_auth.clone(),
        )
    });
    assert_eq!(
        revocations, 1,
        "sign-out sends exactly one revocation request"
    );
    assert_eq!(
        revocation_form.get("token").map(String::as_str),
        Some(refresh_token.as_str()),
        "the refresh token is revoked"
    );
    assert_eq!(
        revocation_form.get("token_type_hint").map(String::as_str),
        Some("refresh_token")
    );
    assert_eq!(
        revocation_form.get("client_id").map(String::as_str),
        Some("pre-client")
    );
    assert!(
        revocation_auth.is_none(),
        "public client with token_endpoint_auth_method none uses no Authorization header"
    );
    let events_wire = format!("{:?}", lab.auth_sink.events());
    assert!(
        !events_wire.contains(&refresh_token) && !events_wire.contains(&access_token),
        "sign-out events never carry tokens"
    );
    assert!(
        !lab.runtime
            .active_tool_names()
            .await
            .iter()
            .any(|name| name == "remote_echo"),
        "tools disappear after sign-out"
    );
    let status = invoke_ipc(&lab.webview, "mcp_auth_status", json!({"server": "remote"}))
        .expect("mcp_auth_status after sign-out");
    assert_eq!(status["auth"], "needs_auth");
    assert!(status["auth_message"]
        .as_str()
        .unwrap_or("")
        .contains("Sign in"));

    // Sign-out is idempotent (no tokens → still needs_auth, nothing errors).
    let again = lab.reviewed("sign_out_mcp").expect("second sign-out");
    assert_eq!(lab.auth_row(&again, "remote")["auth"], "needs_auth");

    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_flow_error_shows_clean_message_and_retry_succeeds() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    lab.fail_first.store(true, Ordering::SeqCst);

    // No configured client → dynamic client registration.
    let overview = lab.add_server("remote", json!({"auto": true, "scope": "mcp:tools"}));
    let row = lab.auth_row(&overview, "remote");
    assert_eq!(row["auth"], "needs_auth");
    assert_eq!(row["oauth"]["client_id"], Value::Null);
    assert_eq!(row["oauth"]["configured"], true);

    // First sign-in: the browser opener fails (no authorize request is made).
    let pending = lab.reviewed("start_mcp_oauth").expect("start IPC");
    assert_eq!(pending["auth"], "pending");
    let failed = lab
        .auth_sink
        .wait_for(
            "error",
            |event| event.server == "remote" && event.auth == McpAuthState::Error,
            WAIT,
        )
        .await;
    let message = failed.auth_message.clone().unwrap_or_default();
    assert!(message.contains("simulated browser failure"), "{message}");
    let overview = wait_for_overview(&lab, "error state", |overview| {
        overview["mcp_servers"][0]["auth"] == "error"
    })
    .await;
    let row = lab.auth_row(&overview, "remote");
    assert_eq!(row["auth"], "error");
    assert!(
        row["auth_message"]
            .as_str()
            .unwrap_or("")
            .contains("simulated browser failure"),
        "{row}"
    );
    assert_eq!(row["connected"], false);
    assert!(
        !lab.token_file().exists(),
        "failed sign-in writes no tokens"
    );
    assert!(
        lab.mock.with(|state| state.last_authorize.is_empty()),
        "the browser was never opened"
    );
    // The flow never persists a registration on failure; a fresh attempt
    // registers again and succeeds.
    let registration_after_failure = lab.mock.with(|state| state.registration_requests);
    assert_eq!(registration_after_failure, 1);

    // Retry (no tokens → starts a fresh interactive sign-in).
    let retry = lab.reviewed("retry_mcp_auth").expect("retry_mcp_auth IPC");
    assert_eq!(retry["auth"], "pending");
    lab.follow_current_authorization().await;
    lab.auth_sink
        .wait_for(
            "authorized after retry",
            |event| event.server == "remote" && event.auth == McpAuthState::Authorized,
            WAIT,
        )
        .await;
    let overview = wait_for_overview(&lab, "authorized after retry", |overview| {
        let row = &overview["mcp_servers"][0];
        row["auth"] == "authorized" && row["connected"] == true
    })
    .await;
    let row = lab.auth_row(&overview, "remote");
    assert_eq!(row["tool_count"], 1);
    assert!(row["oauth"]["enabled"] == true);
    assert!(
        lab.runtime
            .active_tool_names()
            .await
            .iter()
            .any(|name| name == "remote_echo"),
        "retry sign-in reconnects the tools"
    );
    assert_eq!(lab.mock.with(|state| state.registration_requests), 2);
    assert!(lab.token_file().exists());

    // Event order: pending → error → pending → authorized.
    let states: Vec<McpAuthState> = lab
        .auth_sink
        .events()
        .into_iter()
        .filter(|event| event.server == "remote")
        .map(|event| event.auth)
        .collect();
    assert_eq!(
        states,
        vec![
            McpAuthState::Pending,
            McpAuthState::Error,
            McpAuthState::Pending,
            McpAuthState::Authorized,
        ],
        "event order"
    );
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_disable_keeps_tokens_and_delete_removes_them() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    lab.add_server("remote", json!({"auto": true}));
    lab.reviewed("start_mcp_oauth").expect("start IPC");
    lab.follow_current_authorization().await;
    lab.auth_sink
        .wait_for(
            "authorized",
            |event| event.server == "remote" && event.auth == McpAuthState::Authorized,
            WAIT,
        )
        .await;
    wait_for_overview(&lab, "authorized", |overview| {
        overview["mcp_servers"][0]["auth"] == "authorized"
            && overview["mcp_servers"][0]["connected"] == true
    })
    .await;
    assert!(lab.token_file().exists());

    // Disabling keeps the stored tokens (re-enabling must not need sign-in).
    let disabled = invoke_ipc(
        &lab.webview,
        "set_mcp_server_enabled",
        json!({"name": "remote", "enabled": false}),
    )
    .expect("disable IPC");
    assert_eq!(lab.auth_row(&disabled, "remote")["enabled"], false);
    assert_eq!(lab.auth_row(&disabled, "remote")["connected"], false);
    assert!(
        lab.token_file().exists(),
        "disabling keeps the OAuth tokens"
    );
    assert!(lab.token_store_json().expect("store")["servers"]["remote"].is_object());

    // Re-enabling reconnects with the stored token; no new sign-in is needed.
    let enabled = invoke_ipc(
        &lab.webview,
        "set_mcp_server_enabled",
        json!({"name": "remote", "enabled": true}),
    )
    .expect("enable IPC");
    let row = lab.auth_row(&enabled, "remote");
    assert_eq!(row["enabled"], true);
    assert_eq!(row["auth"], "authorized");
    assert_eq!(row["connected"], true);
    assert_eq!(row["tool_count"], 1);
    assert!(
        lab.runtime
            .active_tool_names()
            .await
            .iter()
            .any(|name| name == "remote_echo"),
        "re-enabling reconnects the tools from the stored token"
    );
    let states: Vec<McpAuthState> = lab
        .auth_sink
        .events()
        .into_iter()
        .filter(|event| event.server == "remote")
        .map(|event| event.auth)
        .collect();
    assert_eq!(
        states,
        vec![McpAuthState::Pending, McpAuthState::Authorized],
        "no second sign-in event after re-enabling"
    );

    // Deleting removes the server and its stored OAuth tokens.
    let deleted = invoke_ipc(&lab.webview, "delete_mcp_server", json!({"name": "remote"}))
        .expect("delete IPC");
    assert!(deleted["mcp_servers"].as_array().expect("rows").is_empty());
    assert!(
        !lab.token_file().exists(),
        "deleting a server deletes its stored OAuth credentials"
    );
    assert!(!lab
        .runtime
        .active_tool_names()
        .await
        .iter()
        .any(|name| name == "remote_echo"));
    let status = invoke_ipc(&lab.webview, "mcp_auth_status", json!({"server": "remote"}))
        .expect_err("deleted server status");
    assert!(
        status.as_str().unwrap_or("").contains("not found"),
        "{status}"
    );
    let start = invoke_ipc(&lab.webview, "start_mcp_oauth", json!({"server": "remote"}))
        .expect_err("deleted server sign-in");
    assert!(
        start.as_str().unwrap_or("").contains("not found"),
        "{start}"
    );
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_stdio_servers_and_bad_inputs_are_refused_cleanly() {
    let _env = ENV_LOCK.lock().await;
    let lab = start_lab().await;

    // A stdio server can be configured with the form; OAuth is refused for it.
    let overview = invoke_ipc(
        &lab.webview,
        "upsert_mcp_server",
        json!({"input": {
            "name": "local",
            "transport": "stdio",
            "command": "echo",
            "args": ["hi"],
            "enabled": true,
        }}),
    )
    .expect("add stdio server");
    let row = lab.auth_row(&overview, "local");
    assert_eq!(row["auth"], "none", "stdio servers have no OAuth state");
    assert_eq!(row["oauth"]["enabled"], true);
    assert_eq!(row["oauth"]["configured"], false);
    let status = invoke_ipc(&lab.webview, "mcp_auth_status", json!({"server": "local"}))
        .expect("stdio auth status");
    assert_eq!(status["auth"], "none");
    assert_eq!(status["auth_message"], Value::Null);
    let start = invoke_ipc(&lab.webview, "start_mcp_oauth", json!({"server": "local"}))
        .expect_err("stdio sign-in refused");
    assert!(
        start
            .as_str()
            .unwrap_or("")
            .contains("only applies to HTTP servers"),
        "{start}"
    );
    let sign_out = invoke_ipc(&lab.webview, "sign_out_mcp", json!({"server": "local"}))
        .expect_err("stdio sign-out refused");
    assert!(
        sign_out.as_str().unwrap_or("").contains("no OAuth sign-in"),
        "{sign_out}"
    );

    // Invalid OAuth form fields are rejected before anything is written.
    let bad_redirect = invoke_ipc(
        &lab.webview,
        "upsert_mcp_server",
        json!({"input": {
            "name": "remote",
            "transport": "http",
            "url": lab.mock.mcp_url(),
            "enabled": true,
            "oauth": {"clientId": "c", "redirectUri": "http://evil.example/callback"},
        }}),
    )
    .expect_err("bad redirect URI");
    assert!(
        bad_redirect.as_str().unwrap_or("").contains("redirect URI"),
        "{bad_redirect}"
    );
    let bad_metadata = invoke_ipc(
        &lab.webview,
        "upsert_mcp_server",
        json!({"input": {
            "name": "remote",
            "transport": "http",
            "url": lab.mock.mcp_url(),
            "enabled": true,
            "oauth": {"clientId": "c", "authServerMetadataUrl": "http://evil.example/metadata"},
        }}),
    )
    .expect_err("bad metadata URL");
    assert!(
        bad_metadata.as_str().unwrap_or("").contains("https"),
        "{bad_metadata}"
    );
    assert!(
        lab.overview()["mcp_servers"]
            .as_array()
            .expect("rows")
            .iter()
            .all(|row| row["name"] != "remote"),
        "invalid OAuth input writes nothing"
    );
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_sign_out_and_deletion_preserve_a_replacement_during_revocation() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    lab.mock.with(|state| {
        state.clients.insert("pre-client".to_owned(), None);
    });
    lab.add_server("remote", json!({"auto": true, "clientId": "pre-client"}));
    lab.reviewed("start_mcp_oauth").unwrap();
    lab.follow_current_authorization().await;
    wait_for_overview(&lab, "signed in", |overview| {
        let row = &overview["mcp_servers"][0];
        row["auth"] == "authorized" && row["connected"] == true
    })
    .await;
    let store = OAuthTokenStore::new(lab.token_file());

    for action in ["sign_out_mcp", "delete_mcp_server"] {
        let (arrived, waiting) = tokio::sync::oneshot::channel();
        let (resume, held) = tokio::sync::oneshot::channel();
        lab.mock
            .with(|state| state.revocation_gate = Some((arrived, held)));
        let old = store.read_server("remote").unwrap().unwrap();
        let mut newer = old.clone();
        newer.tokens.access_token = format!("replacement-{action}");
        newer.tokens.refresh_token = Some(format!("new-refresh-{action}"));
        let writer = store.clone();
        let task = tokio::spawn(async move {
            tokio::time::timeout(WAIT, waiting).await.unwrap().unwrap();
            writer.write_server("remote", &newer).unwrap();
            writer.write_server("other", &newer).unwrap();
            let before = std::fs::read(writer.path()).unwrap();
            resume.send(()).unwrap();
            before
        });
        if action == "sign_out_mcp" {
            let failed = lab.reviewed(action).unwrap_err();
            let error = failed.as_str().unwrap();
            assert!(error.contains("sign-in changed"), "{error}");
            assert!(!error.contains(&old.tokens.access_token));
            assert!(!error.contains(old.tokens.refresh_token.as_deref().unwrap()));
            assert!(!error.contains("replacement-") && !error.contains("new-refresh-"));
            assert_eq!(lab.auth_row(&lab.overview(), "remote")["connected"], true);
        } else {
            let overview = invoke_ipc(&lab.webview, action, json!({"name": "remote"})).unwrap();
            assert!(overview["mcp_servers"].as_array().unwrap().is_empty());
        }
        assert_eq!(std::fs::read(store.path()).unwrap(), task.await.unwrap());
        assert_eq!(
            lab.mock
                .with(|state| state.last_revocation_form.get("token").cloned()),
            old.tokens.refresh_token
        );
    }
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_pending_browser_sign_in_preserves_a_later_external_account() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    lab.mock.with(|state| {
        state.clients.insert("pre-client".to_owned(), None);
    });
    lab.add_server("remote", json!({"auto": true, "clientId": "pre-client"}));
    lab.reviewed("start_mcp_oauth").unwrap();
    lab.follow_current_authorization().await;
    wait_for_overview(&lab, "signed in", |overview| {
        overview["mcp_servers"][0]["connected"] == true
    })
    .await;
    let store = OAuthTokenStore::new(lab.token_file());
    let mut newer = store.read_server("remote").unwrap().unwrap();
    lab.reviewed("start_mcp_oauth").unwrap();
    let authorization = lab.authorization_url().await;
    newer.tokens.access_token = "other-client-token".into();
    store.write_server("remote", &newer).unwrap();
    let before = std::fs::read(store.path()).unwrap();
    lab.follow_authorization(authorization).await;
    let error = lab
        .auth_sink
        .wait_for(
            "stale browser sign-in",
            |event| event.server == "remote" && event.auth == McpAuthState::Error,
            WAIT,
        )
        .await;
    let message = error.auth_message.unwrap();
    assert!(message.contains("sign-in changed"), "{message}");
    assert!(!message.contains(&newer.tokens.access_token));
    assert_eq!(std::fs::read(store.path()).unwrap(), before);
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_server_cleanup_rejects_unreadable_accounts_before_committing() {
    let _env = ENV_LOCK.lock().await;
    let lab = start_lab().await;
    lab.add_server("remote", json!({"auto": true}));
    let path = lab.token_file();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let malformed = b"{malformed-private-token";
    std::fs::write(&path, malformed).unwrap();
    let failed =
        invoke_ipc(&lab.webview, "delete_mcp_server", json!({"name": "remote"})).unwrap_err();
    assert!(!failed.to_string().contains("private-token"));
    assert_eq!(std::fs::read(path).unwrap(), malformed);
    assert_eq!(lab.auth_row(&lab.overview(), "remote")["name"], "remote");
    lab.mock
        .with(|state| assert_eq!(state.revocation_requests, 0));
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_oauth_sign_out_still_deletes_local_tokens_when_revocation_fails() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    // The authorization server advertises `/revoke` but answers it with HTTP 500.
    lab.mock.with(|state| {
        state.revocation_status = 500;
        state.clients.insert("pre-client".to_owned(), None);
    });
    lab.add_server(
        "remote",
        json!({"auto": true, "clientId": "pre-client", "scope": "mcp:tools"}),
    );
    let pending = lab
        .reviewed("start_mcp_oauth")
        .expect("start_mcp_oauth IPC");
    assert_eq!(pending["auth"], "pending");
    lab.follow_current_authorization().await;
    let _ = wait_for_overview(&lab, "authorized + connected", |overview| {
        let row = &overview["mcp_servers"][0];
        row["name"] == "remote" && row["auth"] == "authorized" && row["connected"] == true
    })
    .await;
    let store = lab.token_store_json().expect("token store json");
    let refresh_token = store["servers"]["remote"]["tokens"]["refresh_token"]
        .as_str()
        .expect("stored refresh token")
        .to_owned();
    let token_path = lab.token_file();
    assert!(token_path.exists(), "signed in: local token entry exists");

    // Revocation answers 500 but sign-out still succeeds and deletes the local entry.
    let signed_out = lab
        .reviewed("sign_out_mcp")
        .expect("sign-out must succeed even when revocation fails");
    let row = lab.auth_row(&signed_out, "remote");
    assert_eq!(row["auth"], "needs_auth");
    assert_eq!(row["connected"], false);
    assert!(
        !token_path.exists(),
        "local tokens are deleted even when the revocation endpoint fails"
    );
    let (requests, form, auth_header) = lab.mock.with(|state| {
        (
            state.revocation_requests,
            state.last_revocation_form.clone(),
            state.last_revocation_auth.clone(),
        )
    });
    assert_eq!(requests, 1, "one RFC 7009 revocation POST was attempted");
    assert_eq!(
        form.get("token").map(String::as_str),
        Some(refresh_token.as_str()),
        "the failed revocation request still targeted the refresh token"
    );
    assert_eq!(
        form.get("token_type_hint").map(String::as_str),
        Some("refresh_token")
    );
    assert!(auth_header.is_none());
    // Neither the auth event stream nor the returned overview carries the token.
    let events_wire = format!("{:?}", lab.auth_sink.events());
    let overview_wire = signed_out.to_string();
    assert!(!events_wire.contains(&refresh_token) && !overview_wire.contains(&refresh_token));
    assert!(!overview_wire.contains("client-secret"));

    // Idempotent second sign-out: nothing stored, so no second revocation request.
    let again = lab.reviewed("sign_out_mcp").expect("second sign-out");
    assert_eq!(lab.auth_row(&again, "remote")["auth"], "needs_auth");
    assert_eq!(
        lab.mock.with(|state| state.revocation_requests),
        1,
        "no stored token means local-only sign-out"
    );
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_review_requires_the_original_window_workspace_registration_and_account() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    lab.mock.with(|state| {
        state.clients.insert("pre-client".to_owned(), None);
    });
    lab.add_server("remote", json!({"auto":true,"clientId":"pre-client"}));
    let receipt = |lab: &Lab| {
        lab.auth_row(&lab.overview(), "remote")["auth_revision"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let reject = |lab: &Lab, revision: &str| {
        for command in ["start_mcp_oauth", "retry_mcp_auth", "sign_out_mcp"] {
            let error = invoke_ipc(
                &lab.webview,
                command,
                json!({"server":"remote","revision":revision}),
            )
            .unwrap_err();
            assert_eq!(error, crate::app::mcp_auth_review::CHANGED);
        }
    };
    let original = receipt(&lab);
    assert_eq!(original.len(), 32);
    assert_eq!(receipt(&lab), original);
    for command in ["start_mcp_oauth", "retry_mcp_auth", "sign_out_mcp"] {
        assert_eq!(
            invoke_ipc(&lab.webview, command, json!({"server":"remote"})).unwrap_err(),
            crate::app::mcp_auth_review::CHANGED
        );
    }
    reject(&lab, "unreviewed");
    lab.runtime.disconnect_reviews(false);
    reject(&lab, &original);
    let before = receipt(&lab);
    assert_ne!(before, original);
    let destination = lab.fixture.add_workspace("second");
    lab.runtime
        .open_workspace(destination.to_str().unwrap())
        .await
        .unwrap();
    reject(&lab, &before);
    let before = receipt(&lab);
    let config = &lab.fixture.paths().global_config;
    let old = std::fs::read_to_string(config).unwrap();
    assert!(old.contains("pre-client"));
    std::fs::write(config, old.replace("pre-client", "replacement-client")).unwrap();
    reject(&lab, &before);
    assert!(lab
        .auth_row(&lab.overview(), "remote")
        .get("auth_revision")
        .is_none());
    std::fs::write(config, &old).unwrap();
    reject(&lab, &before);
    let issued = receipt(&lab);
    std::fs::write(config, format!("{old}\n# harmless unrelated edit\n")).unwrap();
    assert_eq!(receipt(&lab), issued);
    assert!(lab.opener_rx.try_recv().is_err());
    assert!(!lab.token_file().exists());
    lab.reviewed("start_mcp_oauth").unwrap();
    lab.follow_current_authorization().await;
    wait_for_overview(&lab, "reviewed sign-in", |v| {
        v["mcp_servers"][0]["connected"] == true
    })
    .await;
    let before = receipt(&lab);
    let store = OAuthTokenStore::new(lab.token_file());
    let mut replacement = store.read_server("remote").unwrap().unwrap();
    store.write_server("other", &replacement).unwrap();
    assert_eq!(receipt(&lab), before);
    replacement.tokens.access_token = "private-replacement-label".to_owned();
    store.write_server("remote", &replacement).unwrap();
    let expected = std::fs::read(store.path()).unwrap();
    reject(&lab, &before);
    assert_eq!(std::fs::read(store.path()).unwrap(), expected);
    assert_ne!(receipt(&lab), before);
    assert!(!lab
        .overview()
        .to_string()
        .contains("private-replacement-label"));
    assert_eq!(lab.mock.with(|state| state.revocation_requests), 0);
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_review_rechecks_registration_before_opening_browser_and_saving() {
    let _env = ENV_LOCK.lock().await;
    for before_browser in [true, false] {
        let mut lab = start_lab().await;
        lab.mock.with(|state| {
            state.clients.insert("pre-client".to_owned(), None);
        });
        lab.add_server("remote", json!({"auto":true,"clientId":"pre-client"}));
        let change = |lab: &Lab| {
            let path = &lab.fixture.paths().global_config;
            let old = std::fs::read_to_string(path).unwrap();
            assert!(old.contains("pre-client"));
            std::fs::write(path, old.replace("pre-client", "replacement-client")).unwrap();
        };
        if before_browser {
            let (arrived, waiting) = tokio::sync::oneshot::channel();
            let (resume, held) = tokio::sync::oneshot::channel();
            lab.mock
                .with(|state| state.discovery_gate = Some((arrived, held)));
            lab.reviewed("start_mcp_oauth").unwrap();
            tokio::time::timeout(WAIT, waiting).await.unwrap().unwrap();
            change(&lab);
            resume.send(()).unwrap();
        } else {
            lab.reviewed("start_mcp_oauth").unwrap();
            let url = lab.authorization_url().await;
            change(&lab);
            lab.follow_authorization(url).await;
        }
        let error = lab
            .auth_sink
            .wait_for(
                "stale reviewed registration",
                |event| event.server == "remote" && event.auth == McpAuthState::Error,
                WAIT,
            )
            .await;
        assert_eq!(
            error.auth_message.as_deref(),
            Some(crate::app::mcp_auth_review::CHANGED)
        );
        assert!(lab.opener_rx.try_recv().is_err());
        assert!(!lab.token_file().exists());
        assert!(lab
            .auth_row(&lab.overview(), "remote")
            .get("auth_revision")
            .is_none());
        lab.runtime.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_review_sign_out_abandons_local_removal_after_window_reload() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    lab.mock.with(|state| {
        state.clients.insert("pre-client".to_owned(), None);
    });
    lab.add_server("remote", json!({"auto":true,"clientId":"pre-client"}));
    lab.reviewed("start_mcp_oauth").unwrap();
    lab.follow_current_authorization().await;
    wait_for_overview(&lab, "reviewed login", |v| {
        v["mcp_servers"][0]["connected"] == true
    })
    .await;
    let before = std::fs::read(lab.token_file()).unwrap();
    let (arrived, waiting) = tokio::sync::oneshot::channel();
    let (resume, held) = tokio::sync::oneshot::channel();
    lab.mock
        .with(|state| state.revocation_gate = Some((arrived, held)));
    let runtime = Arc::clone(&lab.runtime);
    let change = tokio::spawn(async move {
        tokio::time::timeout(WAIT, waiting).await.unwrap().unwrap();
        runtime.disconnect_reviews(false);
        resume.send(()).unwrap();
    });
    let result = lab.reviewed("sign_out_mcp").unwrap_err();
    change.await.unwrap();
    assert_eq!(result, crate::app::mcp_auth_review::CHANGED);
    assert_eq!(std::fs::read(lab.token_file()).unwrap(), before);
    assert_eq!(lab.mock.with(|state| state.revocation_requests), 1);
    lab.runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_review_reports_account_replacement_after_save_before_reconnect() {
    let _env = ENV_LOCK.lock().await;
    let mut lab = start_lab().await;
    lab.mock.with(|state| {
        state.clients.insert("pre-client".to_owned(), None);
    });
    lab.add_server("remote", json!({"auto":true,"clientId":"pre-client"}));
    let (arrived, waiting) = tokio::sync::oneshot::channel();
    let (resume, held) = tokio::sync::oneshot::channel();
    lab.mock
        .with(|state| state.reconnect_gate = Some((arrived, held)));
    lab.reviewed("start_mcp_oauth").unwrap();
    lab.follow_current_authorization().await;
    tokio::time::timeout(WAIT, waiting).await.unwrap().unwrap();
    let store = OAuthTokenStore::new(lab.token_file());
    let mut replacement = store.read_server("remote").unwrap().unwrap();
    replacement.tokens.access_token = "replacement-after-save".to_owned();
    // A concurrent valid sign-in. Do not prompt the normal 401 refresh
    // during the subsequent tools/list request.
    lab.mock.with(|state| {
        state.access.insert(replacement.tokens.access_token.clone());
    });
    store.write_server("remote", &replacement).unwrap();
    let before = std::fs::read(store.path()).unwrap();
    resume.send(()).unwrap();
    let error = lab
        .auth_sink
        .wait_for(
            "replaced while reconnecting",
            |event| event.server == "remote" && event.auth != McpAuthState::Pending,
            WAIT,
        )
        .await;
    assert_eq!(error.auth, McpAuthState::Error);
    assert_eq!(
        error.auth_message.as_deref(),
        Some(crate::app::mcp_auth_review::CHANGED)
    );
    let overview = lab.overview();
    let row = lab.auth_row(&overview, "remote");
    assert_eq!(row["auth"], "error");
    assert_eq!(row["connected"], false);
    assert!(!overview.to_string().contains("replacement-after-save"));
    assert_eq!(std::fs::read(store.path()).unwrap(), before);
    lab.runtime.shutdown().await;
}
