//! In-process remote control server (T14).
//!
//! Opt-in, default-OFF HTTP server that shares the **live** [`crate::AppRuntime`]
//! so a paired phone/browser controls exactly the same harness, session and
//! workspace as the desktop window. It is deliberately scoped to remote
//! control (no OpenAPI sidecar, no daemon, no separate database, no arbitrary
//! file or settings access).
//!
//! Security model:
//! - 6-digit pairing PIN generated on server start (and regenerated on demand),
//!   shown only in the desktop Settings UI / QR, never in HTTP or logs.
//! - `POST /api/auth` checks the PIN in constant time (per-IP rate limit,
//!   5 failures/minute → 429) and sets an in-memory random session token in an
//!   `HttpOnly; SameSite=Strict; Path=/` cookie (30 days).
//! - Every other `/api/*` route (plus the JSON 404 fallback) requires that
//!   cookie. Mutating `/api/*` calls additionally require `X-TC-Remote: 1` and
//!   `Content-Type: application/json` (CSRF). There is no permissive CORS.
//! - Only the existing runtime snapshot/home and the current pending permission
//!   prompts are exposed; no config, keys, secrets or arbitrary paths/commands.
//!   Project open is allowlisted to the current workspace or a Home project.
//! - LAN HTTP is unencrypted (the Settings page says so); Tailscale HTTPS Serve
//!   is the recommended remote path. The server binds `0.0.0.0` only while the
//!   user enables it and stops cleanly on disable / app exit.
//! - mDNS (`truongcode.local`) and Tailscale are best-effort companions: mDNS
//!   failure never blocks the server, and Tailscale is never required.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::pin::Pin;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use axum::body::to_bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mdns_sd::{DaemonStatus, ServiceDaemon, ServiceInfo};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{PermissionDecision, PermissionRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex};
use uuid::Uuid;

use crate::app::AppRuntime;

pub const DEFAULT_PORT: u16 = 38421;
pub const COOKIE_NAME: &str = "truongcode_remote";
const SESSION_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_FAILURES: usize = 5;
const MDNS_SERVICE_TYPE: &str = "_http._tcp.local.";
const MDNS_HOSTNAME: &str = "truongcode.local";

// ---------------------------------------------------------------------------
// Runtime abstraction (real AppRuntime in production, MockBackend in tests)
// ---------------------------------------------------------------------------

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// Minimal async surface the HTTP handlers need. Production is [`AppRuntime`];
/// tests inject an in-memory mock so no provider/config/key is required.
pub trait RemoteBackend: Send + Sync {
    fn snapshot<'a>(&'a self) -> BoxFut<'a, Value>;
    fn home_overview<'a>(&'a self) -> BoxFut<'a, Value>;
    fn pending_permissions<'a>(&'a self) -> BoxFut<'a, Vec<Value>>;
    fn send_prompt<'a>(&'a self, prompt: String) -> BoxFut<'a, ()>;
    fn cancel_turn<'a>(&'a self) -> BoxFut<'a, ()>;
    fn reply_permission<'a>(
        &'a self,
        request_id: String,
        decision: PermissionDecision,
    ) -> BoxFut<'a, bool>;
    fn open_session_anywhere<'a>(&'a self, session_id: String) -> BoxFut<'a, ()>;
    fn new_session<'a>(&'a self) -> BoxFut<'a, ()>;
    fn rename_session<'a>(&'a self, title: String) -> BoxFut<'a, ()>;
    fn open_workspace<'a>(&'a self, path: String) -> BoxFut<'a, ()>;
    fn set_model<'a>(&'a self, model_id: String) -> BoxFut<'a, ()>;
    fn set_reasoning_effort<'a>(&'a self, effort: Option<String>) -> BoxFut<'a, ()>;
    fn switch_mode<'a>(&'a self, mode: AgentMode) -> BoxFut<'a, ()>;
}

impl RemoteBackend for AppRuntime {
    fn snapshot<'a>(&'a self) -> BoxFut<'a, Value> {
        Box::pin(async move {
            let snapshot = AppRuntime::snapshot(self).await?;
            serde_json::to_value(snapshot)
                .map_err(|error| format!("failed to encode state: {error}"))
        })
    }
    fn home_overview<'a>(&'a self) -> BoxFut<'a, Value> {
        Box::pin(async move {
            let home = self.home_overview().await?;
            serde_json::to_value(home).map_err(|error| format!("failed to encode home: {error}"))
        })
    }
    fn pending_permissions<'a>(&'a self) -> BoxFut<'a, Vec<Value>> {
        Box::pin(async move {
            Ok(self
                .pending_permissions()
                .await
                .iter()
                .map(pending_permission_json)
                .collect())
        })
    }
    fn send_prompt<'a>(&'a self, prompt: String) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::send_prompt(self, &prompt).await.map(|_| ()) })
    }
    fn cancel_turn<'a>(&'a self) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::cancel_turn(self).await.map(|_| ()) })
    }
    fn reply_permission<'a>(
        &'a self,
        request_id: String,
        decision: PermissionDecision,
    ) -> BoxFut<'a, bool> {
        Box::pin(async move { AppRuntime::reply_permission(self, &request_id, decision).await })
    }
    fn open_session_anywhere<'a>(&'a self, session_id: String) -> BoxFut<'a, ()> {
        Box::pin(async move {
            AppRuntime::open_session_anywhere(self, &session_id)
                .await
                .map(|_| ())
        })
    }
    fn new_session<'a>(&'a self) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::new_session(self).await.map(|_| ()) })
    }
    fn rename_session<'a>(&'a self, title: String) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::rename_session(self, &title).await.map(|_| ()) })
    }
    fn open_workspace<'a>(&'a self, path: String) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::open_workspace(self, &path).await.map(|_| ()) })
    }
    fn set_model<'a>(&'a self, model_id: String) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::set_model(self, &model_id).await.map(|_| ()) })
    }
    fn set_reasoning_effort<'a>(&'a self, effort: Option<String>) -> BoxFut<'a, ()> {
        Box::pin(async move {
            AppRuntime::set_reasoning_effort(self, effort.as_deref())
                .await
                .map(|_| ())
        })
    }
    fn switch_mode<'a>(&'a self, mode: AgentMode) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::switch_mode(self, mode).await.map(|_| ()) })
    }
}

/// API shape for a pending permission prompt. Includes the core snake_case
/// `session_id` plus the camelCase `sessionId` alias documented for the remote
/// web client; everything else is the core request verbatim.
fn pending_permission_json(request: &PermissionRequest) -> Value {
    let mut value = json!({
        "id": request.id.to_string(),
        "sessionId": request.session_id.to_string(),
        "session_id": request.session_id.to_string(),
        "action": request.action,
        "target": request.target,
    });
    if let Some(description) = &request.description {
        value["description"] = json!(description);
    }
    value
}

// ---------------------------------------------------------------------------
// Auth: pairing PIN, sessions, rate limit, cookies, CSRF
// ---------------------------------------------------------------------------

fn generate_pin() -> String {
    let value = Uuid::new_v4().as_u128() % 1_000_000;
    format!("{value:06}")
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in a.iter().zip(b.iter()) {
        diff |= left ^ right;
    }
    diff == 0
}

fn valid_pin_shape(candidate: &str) -> bool {
    candidate.len() == 6 && candidate.bytes().all(|byte| byte.is_ascii_digit())
}

/// In-memory pairing state: one PIN, random 256-bit session tokens, per-IP
/// failed-attempt windows. Regenerating the PIN or stopping the server revokes
/// every session.
pub struct RemoteAuth {
    pin: StdMutex<String>,
    sessions: StdMutex<HashMap<String, Instant>>,
    failures: StdMutex<HashMap<String, Vec<Instant>>>,
}

impl RemoteAuth {
    pub fn new() -> Self {
        Self {
            pin: StdMutex::new(generate_pin()),
            sessions: StdMutex::new(HashMap::new()),
            failures: StdMutex::new(HashMap::new()),
        }
    }

    fn lock_pin(&self) -> std::sync::MutexGuard<'_, String> {
        self.pin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Instant>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_failures(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<Instant>>> {
        self.failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Current 6-digit PIN (desktop Settings / QR only; never returned over HTTP
    /// except as `{ok:true}` on a successful pairing).
    pub fn pin(&self) -> String {
        self.lock_pin().clone()
    }

    /// Rotate the PIN and revoke every paired client session.
    pub fn regenerate_pin(&self) -> String {
        let pin = generate_pin();
        *self.lock_pin() = pin.clone();
        self.revoke_all_sessions();
        pin
    }

    /// Constant-time PIN check (`candidate` is trimmed; exactly 6 digits).
    pub fn verify_pin(&self, candidate: &str) -> bool {
        let candidate = candidate.trim();
        if !valid_pin_shape(candidate) {
            return false;
        }
        let expected = self.lock_pin();
        constant_time_eq(expected.as_bytes(), candidate.as_bytes())
    }

    /// Issue a random 256-bit session token with a 30-day expiry.
    pub fn issue_session(&self) -> String {
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut sessions = self.lock_sessions();
        prune_sessions(&mut sessions);
        sessions.insert(
            token.clone(),
            Instant::now() + Duration::from_secs(SESSION_TTL_SECONDS),
        );
        token
    }

    /// True when `token` names a live, unexpired session.
    pub fn validate_session(&self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let mut sessions = self.lock_sessions();
        prune_sessions(&mut sessions);
        sessions.contains_key(token)
    }

    pub fn revoke_session(&self, token: &str) {
        let mut sessions = self.lock_sessions();
        sessions.remove(token);
    }

    pub fn revoke_all_sessions(&self) {
        self.lock_sessions().clear();
    }

    /// Number of live paired client sessions (for Settings).
    pub fn paired_clients(&self) -> usize {
        let mut sessions = self.lock_sessions();
        prune_sessions(&mut sessions);
        sessions.len()
    }

    fn client_key(client: Option<IpAddr>) -> String {
        client
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "local".to_owned())
    }

    /// `Err(retry_after_seconds)` when this client has exhausted its failed PIN
    /// attempts in the current 60s window.
    pub fn attempt_allowed(&self, client: Option<IpAddr>) -> Result<(), u64> {
        let key = Self::client_key(client);
        let mut failures = self.lock_failures();
        let now = Instant::now();
        if let Some(entries) = failures.get_mut(&key) {
            entries.retain(|at| now.duration_since(*at) < RATE_LIMIT_WINDOW);
            if entries.len() >= RATE_LIMIT_MAX_FAILURES {
                let oldest = entries.first().copied().unwrap_or(now);
                let remaining = RATE_LIMIT_WINDOW.saturating_sub(now.duration_since(oldest));
                let seconds = remaining.as_secs().max(1);
                return Err(seconds);
            }
            if entries.is_empty() {
                failures.remove(&key);
            }
        }
        Ok(())
    }

    pub fn record_failure(&self, client: Option<IpAddr>) {
        let key = Self::client_key(client);
        let mut failures = self.lock_failures();
        let now = Instant::now();
        let entries = failures.entry(key).or_default();
        entries.retain(|at| now.duration_since(*at) < RATE_LIMIT_WINDOW);
        entries.push(now);
    }

    pub fn record_success(&self, client: Option<IpAddr>) {
        let key = Self::client_key(client);
        self.lock_failures().remove(&key);
    }
}

impl Default for RemoteAuth {
    fn default() -> Self {
        Self::new()
    }
}

fn prune_sessions(sessions: &mut HashMap<String, Instant>) {
    let now = Instant::now();
    sessions.retain(|_, expires_at| *expires_at > now);
}

fn cookie_token(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(header::COOKIE) {
        let Ok(raw) = value.to_str() else { continue };
        for part in raw.split(';') {
            let part = part.trim();
            if let Some(token) = part.strip_prefix(&format!("{COOKIE_NAME}=")) {
                let token = token.trim();
                if !token.is_empty() {
                    return Some(token.to_owned());
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// HTTP error type + helpers
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
    retry_after: Option<u64>,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after: None,
        }
    }
    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }
    fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Not paired.")
    }
    fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not found.")
    }
    fn too_many(message: impl Into<String>, retry_after: u64) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: message.into(),
            retry_after: Some(retry_after),
        }
    }
    fn from_backend(message: String) -> Self {
        let lowered = message.to_lowercase();
        let status = if lowered.contains("already running")
            || lowered.contains("being updated")
            || lowered.contains("busy")
            || lowered.contains("in progress")
        {
            StatusCode::CONFLICT
        } else if lowered.contains("not found") || lowered.contains("no such") {
            StatusCode::NOT_FOUND
        } else if lowered.contains("cannot be empty")
            || lowered.contains("invalid")
            || lowered.contains("not supported")
            || lowered.contains("unsupported")
            || lowered.contains("cannot open")
            || lowered.contains("does not exist")
            || lowered.contains("no longer exists")
            || lowered.contains("must be")
            || lowered.contains("too long")
            || lowered.contains("cannot be")
        {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        Self::new(status, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.message });
        if let Some(seconds) = self.retry_after {
            body["retryAfterSeconds"] = json!(seconds);
        }
        let mut response = (self.status, Json(body)).into_response();
        if let Some(seconds) = self.retry_after {
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
        }
        response
    }
}

type ApiResult = Result<Json<Value>, ApiError>;

fn with_cookie(mut response: Response, cookie: &str) -> Response {
    if let Ok(value) = HeaderValue::from_str(cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Shared router state.
pub struct RemoteContext {
    backend: Arc<dyn RemoteBackend>,
    auth: Arc<RemoteAuth>,
}

impl RemoteContext {
    pub fn new(backend: Arc<dyn RemoteBackend>, auth: Arc<RemoteAuth>, _port: u16) -> Self {
        Self { backend, auth }
    }

    fn authenticated(&self, headers: &HeaderMap) -> bool {
        cookie_token(headers)
            .map(|token| self.auth.validate_session(&token))
            .unwrap_or(false)
    }

    fn require_auth(&self, headers: &HeaderMap) -> Result<String, ApiError> {
        match cookie_token(headers) {
            Some(token) if self.auth.validate_session(&token) => Ok(token),
            _ => Err(ApiError::unauthorized()),
        }
    }

    async fn state_response(&self) -> ApiResult {
        let snapshot = self
            .backend
            .snapshot()
            .await
            .map_err(ApiError::from_backend)?;
        let home = self
            .backend
            .home_overview()
            .await
            .map_err(ApiError::from_backend)?;
        let pending = self
            .backend
            .pending_permissions()
            .await
            .map_err(ApiError::from_backend)?;
        Ok(Json(json!({
            "snapshot": snapshot,
            "home": home,
            "pendingPermissions": pending,
        })))
    }
}

/// Mutating endpoints require both a non-simple custom header and JSON content
/// type — a cross-site form or simple fetch cannot satisfy this without CORS.
fn require_csrf(headers: &HeaderMap) -> Result<(), ApiError> {
    let marker_ok = headers
        .get("x-tc-remote")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim() == "1")
        .unwrap_or(false);
    let content_type_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
        .unwrap_or(false);
    if marker_ok && content_type_ok {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "Missing or invalid X-TC-Remote / Content-Type header.",
        ))
    }
}

fn invalid_body() -> ApiError {
    ApiError::bad("Invalid JSON body.")
}

fn parse_json<T: for<'de> Deserialize<'de>>(
    body: Result<Json<T>, JsonRejection>,
) -> Result<T, ApiError> {
    body.map(|Json(value)| value).map_err(|_| invalid_body())
}

// ---------------------------------------------------------------------------
// Handlers: static companion files (public), health/auth, protected API
// ---------------------------------------------------------------------------

const INDEX_HTML: &str = include_str!("../../remote-web/index.html");
const APP_JS: &str = include_str!("../../remote-web/app.js");
const STYLES_CSS: &str = include_str!("../../remote-web/styles.css");
const MANIFEST: &str = include_str!("../../remote-web/manifest.webmanifest");
const ICON_PNG: &[u8] = include_bytes!("../../remote-web/icon.png");

fn static_response(content_type: &'static str, bytes: &'static [u8]) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

async fn index() -> Response {
    static_response("text/html; charset=utf-8", INDEX_HTML.as_bytes())
}
async fn app_js() -> Response {
    static_response("text/javascript; charset=utf-8", APP_JS.as_bytes())
}
async fn styles_css() -> Response {
    static_response("text/css; charset=utf-8", STYLES_CSS.as_bytes())
}
async fn manifest() -> Response {
    static_response(
        "application/manifest+json; charset=utf-8",
        MANIFEST.as_bytes(),
    )
}
async fn icon() -> Response {
    static_response("image/png", ICON_PNG)
}

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "app": "truongcode",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn auth_status(State(ctx): State<Arc<RemoteContext>>, headers: HeaderMap) -> Json<Value> {
    Json(json!({ "authenticated": ctx.authenticated(&headers) }))
}

#[derive(Deserialize)]
struct LoginBody {
    pin: String,
}

async fn login(State(ctx): State<Arc<RemoteContext>>, request: Request) -> Response {
    // Manual extraction so the per-client IP extension (inserted by
    // `into_make_service_with_connect_info`) is available in production and
    // absent in in-process router tests (key falls back to "local").
    let client = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let body = match to_bytes(request.into_body(), 16 * 1024).await {
        Ok(bytes) => bytes,
        Err(_) => return ApiError::bad("Request body is too large.").into_response(),
    };
    let parsed: LoginBody = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return invalid_body().into_response(),
    };
    if let Err(retry_after) = ctx.auth.attempt_allowed(client) {
        return ApiError::too_many(
            "Too many failed pairing attempts. Wait a moment and try again.",
            retry_after,
        )
        .into_response();
    }
    if !ctx.auth.verify_pin(&parsed.pin) {
        ctx.auth.record_failure(client);
        return ApiError::new(StatusCode::UNAUTHORIZED, "Incorrect pairing code.").into_response();
    }
    ctx.auth.record_success(client);
    let token = ctx.auth.issue_session();
    let cookie = format!(
        "{COOKIE_NAME}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={SESSION_TTL_SECONDS}"
    );
    with_cookie(Json(json!({ "ok": true })).into_response(), &cookie)
}

async fn logout(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // Auth-only (no CSRF marker): logging out can only clear the caller's own
    // cookie/session, so it is not a state-changing cross-site target. The web
    // client still sends the standard JSON + X-TC-Remote headers.
    let token = ctx.require_auth(&headers)?;
    ctx.auth.revoke_session(&token);
    let cookie = format!("{COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    Ok(with_cookie(
        Json(json!({ "ok": true })).into_response(),
        &cookie,
    ))
}

async fn get_state(State(ctx): State<Arc<RemoteContext>>, headers: HeaderMap) -> ApiResult {
    ctx.require_auth(&headers)?;
    ctx.state_response().await
}

#[derive(Deserialize)]
struct PromptBody {
    prompt: String,
}

async fn post_prompt(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<PromptBody>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let body = parse_json(body)?;
    if body.prompt.trim().is_empty() {
        return Err(ApiError::bad("Prompt cannot be empty."));
    }
    ctx.backend
        .send_prompt(body.prompt)
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

async fn post_cancel(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let _ = parse_json(body)?;
    ctx.backend
        .cancel_turn()
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

#[derive(Deserialize)]
struct PermissionBody {
    #[serde(rename = "requestId", alias = "request_id")]
    request_id: String,
    decision: String,
}

async fn post_permission(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<PermissionBody>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let body = parse_json(body)?;
    let decision = match body.decision.trim() {
        "allow" => PermissionDecision::Allow,
        "allow_always" => PermissionDecision::AllowAlways,
        "deny" => PermissionDecision::Deny,
        other => {
            return Err(ApiError::bad(format!(
                "Unknown permission decision `{other}`. Use allow, allow_always or deny."
            )))
        }
    };
    if body.request_id.trim().is_empty() {
        return Err(ApiError::bad("requestId is required."));
    }
    let delivered = ctx
        .backend
        .reply_permission(body.request_id, decision)
        .await
        .map_err(ApiError::from_backend)?;
    if !delivered {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "That permission request is no longer pending.",
        ));
    }
    ctx.state_response().await
}

#[derive(Deserialize)]
struct SessionOpenBody {
    #[serde(rename = "sessionId", alias = "session_id")]
    session_id: String,
}

async fn post_session_open(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<SessionOpenBody>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let body = parse_json(body)?;
    if body.session_id.trim().is_empty() {
        return Err(ApiError::bad("sessionId is required."));
    }
    ctx.backend
        .open_session_anywhere(body.session_id)
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

async fn post_session_new(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let _ = parse_json(body)?;
    ctx.backend
        .new_session()
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

#[derive(Deserialize)]
struct SessionRenameBody {
    title: String,
}

async fn post_session_rename(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<SessionRenameBody>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let body = parse_json(body)?;
    if body.title.trim().is_empty() {
        return Err(ApiError::bad("Title cannot be empty."));
    }
    ctx.backend
        .rename_session(body.title)
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

#[derive(Deserialize)]
struct ProjectOpenBody {
    path: String,
}

async fn post_project_open(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<ProjectOpenBody>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let body = parse_json(body)?;
    let path = body.path.trim().to_owned();
    if path.is_empty() {
        return Err(ApiError::bad("path is required."));
    }
    // Allowlist: the current workspace or a project already present in the
    // Home overview. Arbitrary paths (or paths outside the app's known
    // workspaces) are refused; the runtime still performs its own validation.
    let snapshot = ctx
        .backend
        .snapshot()
        .await
        .map_err(ApiError::from_backend)?;
    let home = ctx
        .backend
        .home_overview()
        .await
        .map_err(ApiError::from_backend)?;
    let current = snapshot
        .get("workspace_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    let known_project = home
        .get("projects")
        .and_then(Value::as_array)
        .map(|projects| {
            projects
                .iter()
                .any(|project| project.get("path").and_then(Value::as_str) == Some(path.as_str()))
        })
        .unwrap_or(false);
    if path != current && !known_project {
        return Err(ApiError::forbidden(
            "That path is not an allowed project. Only the current workspace or a project from Home can be opened remotely.",
        ));
    }
    ctx.backend
        .open_workspace(path)
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

fn deserialize_effort<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Distinguish a present JSON `null` (`Some(Value::Null)` → reset to
    // Default) from an absent field (`None` → leave the variant untouched).
    Value::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct ModelBody {
    #[serde(rename = "modelId", alias = "model_id")]
    model_id: String,
    #[serde(
        rename = "reasoningEffort",
        alias = "reasoning_effort",
        default,
        deserialize_with = "deserialize_effort"
    )]
    reasoning_effort: Option<Value>,
}

async fn post_model(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<ModelBody>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let body = parse_json(body)?;
    let model_id = body.model_id.trim().to_owned();
    if model_id.is_empty() {
        return Err(ApiError::bad("modelId is required."));
    }
    let snapshot = ctx
        .backend
        .snapshot()
        .await
        .map_err(ApiError::from_backend)?;
    let known = snapshot
        .get("models")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .any(|model| model.get("id").and_then(Value::as_str) == Some(model_id.as_str()))
        })
        .unwrap_or(false);
    if !known {
        return Err(ApiError::bad(format!(
            "Unknown model `{model_id}`. Choose a model from the catalog."
        )));
    }
    // Validate the effort before mutating anything.
    let effort: Option<Option<String>> = match &body.reasoning_effort {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(value)) if value == "default" => Some(None),
        Some(Value::String(value))
            if matches!(value.as_str(), "low" | "medium" | "high" | "xhigh" | "max") =>
        {
            Some(Some(value.clone()))
        }
        Some(_) => {
            return Err(ApiError::bad(
                "reasoningEffort must be null, \"default\", low, medium, high, xhigh or max.",
            ))
        }
    };
    ctx.backend
        .set_model(model_id.clone())
        .await
        .map_err(ApiError::from_backend)?;
    if let Some(effort) = effort {
        ctx.backend
            .set_reasoning_effort(effort)
            .await
            .map_err(ApiError::from_backend)?;
    }
    ctx.state_response().await
}

#[derive(Deserialize)]
struct ModeBody {
    mode: String,
}

async fn post_mode(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<ModeBody>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let body = parse_json(body)?;
    let mode = match body.mode.trim() {
        "build" => AgentMode::Build,
        "plan" => AgentMode::Plan,
        other => {
            return Err(ApiError::bad(format!(
                "Unknown mode `{other}`. Use build or plan."
            )))
        }
    };
    ctx.backend
        .switch_mode(mode)
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

/// Unknown paths and `/api/*` fall through here. Unauthenticated callers get a
/// JSON 401 (never a route map or static index), paired callers a JSON 404.
async fn fallback(State(ctx): State<Arc<RemoteContext>>, headers: HeaderMap) -> Response {
    if ctx.authenticated(&headers) {
        ApiError::not_found().into_response()
    } else {
        ApiError::unauthorized().into_response()
    }
}

/// Build the complete HTTP router shared with the companion web app. No CORS
/// layer is installed: the app is same-origin only.
pub fn build_router(ctx: Arc<RemoteContext>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/index.html", get(index))
        .route("/app.js", get(app_js))
        .route("/styles.css", get(styles_css))
        .route("/manifest.webmanifest", get(manifest))
        .route("/icon.png", get(icon))
        .route("/favicon.ico", get(icon))
        .route("/api/health", get(health))
        .route("/api/auth/status", get(auth_status))
        .route("/api/auth", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/state", get(get_state))
        .route("/api/prompt", post(post_prompt))
        .route("/api/cancel", post(post_cancel))
        .route("/api/permission", post(post_permission))
        .route("/api/session/open", post(post_session_open))
        .route("/api/session/new", post(post_session_new))
        .route("/api/session/rename", post(post_session_rename))
        .route("/api/project/open", post(post_project_open))
        .route("/api/model", post(post_model))
        .route("/api/mode", post(post_mode))
        .fallback(fallback)
        .with_state(ctx)
}

// ---------------------------------------------------------------------------
// mDNS advertisement (`truongcode.local` → bound HTTP port)
// ---------------------------------------------------------------------------

/// Optional `_http._tcp.local.` advertisement. Best-effort: any failure is
/// reported as a warning and never prevents the HTTP server from running.
pub struct MdnsHandle {
    daemon: Option<ServiceDaemon>,
    fullname: Option<String>,
    active: bool,
    warning: Option<String>,
    port: u16,
}

impl MdnsHandle {
    /// Disabled/placeholder handle (used when mDNS is turned off in tests).
    pub fn inactive(port: u16) -> Self {
        Self {
            daemon: None,
            fullname: None,
            active: false,
            warning: None,
            port,
        }
    }

    /// Start advertising `truongcode.local` on `port` (best-effort).
    pub fn start(port: u16) -> Self {
        let mut handle = Self::inactive(port);
        handle.register();
        handle
    }

    fn instance_name() -> String {
        let host = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "truongcode".to_owned());
        let clean: String = host
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-')
            .take(24)
            .collect();
        if clean.is_empty() {
            "truongcode".to_owned()
        } else {
            format!("truongcode-{}", clean.to_lowercase())
        }
    }

    fn register(&mut self) {
        let daemon = match ServiceDaemon::new() {
            Ok(daemon) => daemon,
            Err(error) => {
                self.warning = Some(format!(
                    "mDNS is unavailable on this system ({error}); use the LAN or Tailscale URL instead."
                ));
                tracing::warn!(%error, "mDNS daemon failed to start; remote control continues without it");
                return;
            }
        };
        let instance = Self::instance_name();
        let properties = [("app", "truongcode"), ("path", "/")];
        let info = match ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &instance,
            &format!("{MDNS_HOSTNAME}."),
            "",
            self.port,
            &properties[..],
        ) {
            Ok(info) => info.enable_addr_auto(),
            Err(error) => {
                self.warning = Some(format!(
                    "mDNS advertisement could not be prepared ({error}); use the LAN or Tailscale URL instead."
                ));
                tracing::warn!(%error, "failed to build mDNS service info");
                let _ = daemon.shutdown();
                return;
            }
        };
        let fullname = info.get_fullname().to_owned();
        if let Err(error) = daemon.register(info) {
            self.warning = Some(format!(
                "mDNS registration failed ({error}); use the LAN or Tailscale URL instead."
            ));
            tracing::warn!(%error, "failed to register mDNS service");
            let _ = daemon.shutdown();
            return;
        }
        self.fullname = Some(fullname);
        self.daemon = Some(daemon);
        self.active = true;
        self.warning = None;
    }

    /// Unregister the service and shut the daemon down cleanly (bounded wait).
    pub fn shutdown(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            if let Some(fullname) = self.fullname.take() {
                if let Ok(receiver) = daemon.unregister(&fullname) {
                    let _ = receiver.recv_timeout(Duration::from_millis(250));
                }
            }
            if let Ok(receiver) = daemon.shutdown() {
                let deadline = Instant::now() + Duration::from_secs(1);
                while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                    if remaining.is_zero() {
                        break;
                    }
                    match receiver.recv_timeout(remaining) {
                        Ok(DaemonStatus::Shutdown) | Err(_) => break,
                        Ok(_) => continue,
                    }
                }
            }
        }
        self.active = false;
    }

    pub fn status(&self) -> RemoteMdnsStatus {
        RemoteMdnsStatus {
            active: self.active,
            hostname: MDNS_HOSTNAME.to_owned(),
            url: Some(format!("http://{MDNS_HOSTNAME}:{}", self.port)),
            warning: self.warning.clone(),
        }
    }
}

impl Drop for MdnsHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Tailscale (optional): fixed-argument CLI calls, injectable runner for tests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a fixed program with fixed arguments (no shell interpolation).
pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String>;
}

/// Production runner: direct `std::process::Command` with an argument array.
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .map_err(|error| format!("could not launch `{program}`: {error}"))?;
        Ok(CommandOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteMdnsStatus {
    pub active: bool,
    pub hostname: String,
    pub url: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTailscaleStatus {
    /// The `tailscale` CLI was found and answered.
    pub available: bool,
    /// Tailscale daemon reports `BackendState: Running`.
    pub connected: bool,
    pub machine_name: Option<String>,
    pub tailnet_url: Option<String>,
    pub tailscale_ip: Option<String>,
    /// HTTPS Serve on :443 currently points at our loopback port.
    pub serve_enabled: bool,
    pub error: Option<String>,
    pub guidance: Option<String>,
    pub checked: bool,
}

fn non_empty(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn probe_tailscale(runner: &dyn CommandRunner, port: u16) -> RemoteTailscaleStatus {
    let mut status = RemoteTailscaleStatus {
        checked: true,
        ..RemoteTailscaleStatus::default()
    };
    match runner.run("tailscale", &["version"]) {
        Err(error) => {
            status.error = Some(format!("Tailscale CLI not found: {error}"));
            status.guidance = Some(
                "Install Tailscale on this computer and make sure the `tailscale` command is on your PATH, then refresh. LAN and mDNS pairing still work without it."
                    .to_owned(),
            );
            return status;
        }
        Ok(output) if !output.success => {
            status.error = Some("Tailscale CLI is not available.".to_owned());
            status.guidance = Some(
                "Install Tailscale on this computer and make sure the `tailscale` command is on your PATH, then refresh. LAN and mDNS pairing still work without it."
                    .to_owned(),
            );
            return status;
        }
        Ok(_) => {}
    }
    status.available = true;
    let status_output = match runner.run("tailscale", &["status", "--json"]) {
        Ok(output) => output,
        Err(error) => {
            status.error = Some(format!("Tailscale status failed: {error}"));
            return status;
        }
    };
    let parsed: Value = if status_output.success || !status_output.stdout.trim().is_empty() {
        serde_json::from_str(&status_output.stdout).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let backend = parsed
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let self_node = parsed.get("Self");
    let dns_name = self_node
        .and_then(|node| node.get("DNSName"))
        .and_then(Value::as_str)
        .map(|name| name.trim_end_matches('.').to_owned())
        .filter(|name| !name.is_empty());
    let tailscale_ip = self_node
        .and_then(|node| node.get("TailscaleIPs"))
        .and_then(Value::as_array)
        .and_then(|ips| ips.iter().filter_map(Value::as_str).next())
        .map(str::to_owned);
    status.machine_name = dns_name
        .as_deref()
        .and_then(|name| name.split('.').next())
        .map(str::to_owned);
    status.tailnet_url = dns_name.as_ref().map(|name| format!("https://{name}"));
    status.tailscale_ip = tailscale_ip;
    status.connected = backend == "Running";
    if !status.connected {
        let detail = non_empty(&status_output.stderr);
        let hint = if backend.is_empty() {
            "Tailscale is installed but its status could not be read.".to_owned()
        } else {
            format!("Tailscale is installed but not connected (state: {backend}).")
        };
        status.error = Some(match detail {
            Some(detail) => format!("{hint} {detail}"),
            None => hint,
        });
        status.guidance = Some(
            "Run `tailscale up` in a terminal, sign in to your tailnet, then refresh. LAN and mDNS pairing still work without Tailscale."
                .to_owned(),
        );
        return status;
    }
    // Serve check is advisory: only a positive match counts as enabled.
    let port_string = port.to_string();
    if let Ok(serve_output) = runner.run("tailscale", &["serve", "status", "--json"]) {
        let text = &serve_output.stdout;
        let enabled = serve_output.success
            && !text.trim().is_empty()
            && ((text.contains("https") && text.contains("443"))
                || text.contains(&format!("127.0.0.1:{port_string}")));
        status.serve_enabled = enabled;
    }
    status
}

fn tailscale_enable(
    runner: &dyn CommandRunner,
    port: u16,
) -> Result<RemoteTailscaleStatus, String> {
    let current = probe_tailscale(runner, port);
    let target = format!("http://127.0.0.1:{port}");
    match runner.run("tailscale", &["serve", "--bg", "--https=443", target.as_str()]) {
        Ok(output) if output.success => {
            let mut refreshed = probe_tailscale(runner, port);
            if !refreshed.connected {
                refreshed.connected = current.connected;
            }
            refreshed.serve_enabled = true;
            refreshed.error = None;
            refreshed.guidance = None;
            Ok(refreshed)
        }
        Ok(output) => {
            let detail = non_empty(&output.stderr)
                .or_else(|| non_empty(&output.stdout))
                .unwrap_or_else(|| "tailscale serve exited unsuccessfully".to_owned());
            Err(format!(
                "Tailscale could not enable HTTPS Serve: {detail} Make sure Tailscale is running, HTTPS certificates are enabled for your tailnet, and your account can run `tailscale serve` (admin/operator). LAN/mDNS pairing still works."
            ))
        }
        Err(error) => Err(format!(
            "Could not run `tailscale serve`: {error}. Check that Tailscale is installed and on PATH."
        )),
    }
}

fn tailscale_disable(
    runner: &dyn CommandRunner,
    port: u16,
) -> Result<RemoteTailscaleStatus, String> {
    match runner.run("tailscale", &["serve", "--https=443", "off"]) {
        Ok(output) if output.success => {
            let mut refreshed = probe_tailscale(runner, port);
            refreshed.serve_enabled = false;
            refreshed.error = None;
            refreshed.guidance = None;
            Ok(refreshed)
        }
        Ok(output) => {
            let detail = non_empty(&output.stderr)
                .or_else(|| non_empty(&output.stdout))
                .unwrap_or_else(|| "tailscale serve exited unsuccessfully".to_owned());
            Err(format!("Tailscale could not disable HTTPS Serve: {detail}"))
        }
        Err(error) => Err(format!(
            "Could not run `tailscale serve`: {error}. Check that Tailscale is installed and on PATH."
        )),
    }
}

// ---------------------------------------------------------------------------
// Status payload (Tauri → Settings UI only)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteUrls {
    pub mdns: Option<String>,
    pub lan: Option<String>,
    pub loopback: String,
    pub tailscale: Option<String>,
    pub direct_tailscale: Option<String>,
    pub preferred_pairing_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteStatus {
    pub running: bool,
    pub port: u16,
    /// Desktop-only secret: shown in Settings and encoded in the QR fragment.
    pub pairing_code: Option<String>,
    pub qr_svg: Option<String>,
    pub urls: RemoteUrls,
    pub mdns: RemoteMdnsStatus,
    pub tailscale: RemoteTailscaleStatus,
    pub paired_clients: usize,
    pub last_error: Option<String>,
}

fn detect_lan_ipv4() -> Option<String> {
    // UDP connect only selects the outbound interface; no packet is sent.
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    let address = socket.local_addr().ok()?.ip();
    match address {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}

fn pair_url(base: &str, pin: &str) -> String {
    format!("{}/#pair={pin}", base.trim_end_matches('/'))
}

fn make_qr_svg(data: &str) -> Option<String> {
    use qrcode::render::svg;
    use qrcode::QrCode;
    let code = QrCode::new(data.as_bytes()).ok()?;
    Some(
        code.render::<svg::Color>()
            .min_dimensions(236, 236)
            .quiet_zone(true)
            .dark_color(svg::Color("#111111"))
            .light_color(svg::Color("#ffffff"))
            .build(),
    )
}

fn build_urls(
    port: u16,
    mdns_active: bool,
    tailscale: &RemoteTailscaleStatus,
    pin: Option<&str>,
) -> RemoteUrls {
    let loopback = format!("http://127.0.0.1:{port}");
    let lan = detect_lan_ipv4().map(|ip| format!("http://{ip}:{port}"));
    let mdns = Some(format!("http://{MDNS_HOSTNAME}:{port}"));
    let tailscale_url = tailscale
        .serve_enabled
        .then(|| tailscale.tailnet_url.clone())
        .flatten();
    let direct_tailscale = tailscale
        .tailscale_ip
        .as_ref()
        .map(|ip| format!("http://{ip}:{port}"));
    let preferred_base = tailscale_url
        .clone()
        .or_else(|| mdns_active.then(|| format!("http://{MDNS_HOSTNAME}:{port}")))
        .or_else(|| lan.clone())
        .unwrap_or_else(|| loopback.clone());
    let preferred_pairing_url = pin.map(|pin| pair_url(&preferred_base, pin));
    RemoteUrls {
        mdns,
        lan,
        loopback,
        tailscale: tailscale_url,
        direct_tailscale,
        preferred_pairing_url,
    }
}

// ---------------------------------------------------------------------------
// RemoteControl: Tauri-managed lifecycle (start/stop, PIN rotate, Tailscale)
// ---------------------------------------------------------------------------

struct RunningServer {
    port: u16,
    auth: Arc<RemoteAuth>,
    mdns: MdnsHandle,
    shutdown: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
    tailscale_managed: bool,
}

struct RemoteInner {
    running: Option<RunningServer>,
    port: u16,
    last_error: Option<String>,
}

/// Lifecycle + status owner for the opt-in remote control server. Managed as
/// `Arc<RemoteControl>` in Tauri state, so Settings can start/stop it at
/// runtime and app exit shuts it down cleanly. Off by default on every launch;
/// the pairing PIN rotates on each start and on explicit regeneration.
pub struct RemoteControl {
    backend: Arc<dyn RemoteBackend>,
    runner: Arc<dyn CommandRunner>,
    mdns_enabled: bool,
    inner: Mutex<RemoteInner>,
}

impl RemoteControl {
    pub fn new(runtime: Arc<AppRuntime>) -> Self {
        Self::with_parts(runtime, Arc::new(SystemRunner), true)
    }

    pub fn with_parts(
        backend: Arc<dyn RemoteBackend>,
        runner: Arc<dyn CommandRunner>,
        mdns_enabled: bool,
    ) -> Self {
        Self {
            backend,
            runner,
            mdns_enabled,
            inner: Mutex::new(RemoteInner {
                running: None,
                port: DEFAULT_PORT,
                last_error: None,
            }),
        }
    }

    fn build_status_locked(
        &self,
        inner: &RemoteInner,
        tailscale: RemoteTailscaleStatus,
    ) -> RemoteStatus {
        if let Some(running) = &inner.running {
            let pin = running.auth.pin();
            let mdns_status = running.mdns.status();
            let urls = build_urls(running.port, mdns_status.active, &tailscale, Some(&pin));
            let qr_svg = urls.preferred_pairing_url.as_deref().and_then(make_qr_svg);
            RemoteStatus {
                running: true,
                port: running.port,
                pairing_code: Some(pin),
                qr_svg,
                urls,
                mdns: mdns_status,
                tailscale,
                paired_clients: running.auth.paired_clients(),
                last_error: inner.last_error.clone(),
            }
        } else {
            let urls = build_urls(inner.port, false, &tailscale, None);
            RemoteStatus {
                running: false,
                port: inner.port,
                pairing_code: None,
                qr_svg: None,
                urls,
                mdns: RemoteMdnsStatus {
                    active: false,
                    hostname: MDNS_HOSTNAME.to_owned(),
                    url: None,
                    warning: None,
                },
                tailscale,
                paired_clients: 0,
                last_error: inner.last_error.clone(),
            }
        }
    }

    /// Current status. Probes Tailscale (bounded synchronous CLI calls) and
    /// never returns a PIN unless the server is running.
    pub async fn status(&self) -> RemoteStatus {
        let inner = self.inner.lock().await;
        let port = inner
            .running
            .as_ref()
            .map(|running| running.port)
            .unwrap_or(inner.port);
        let tailscale = probe_tailscale(self.runner.as_ref(), port);
        self.build_status_locked(&inner, tailscale)
    }

    /// Start the server on `0.0.0.0:<port>` (default 38421) with a fresh PIN.
    pub async fn start(&self, port: Option<u16>) -> Result<RemoteStatus, String> {
        let mut inner = self.inner.lock().await;
        if inner.running.is_some() {
            let port = inner
                .running
                .as_ref()
                .map(|running| running.port)
                .unwrap_or(DEFAULT_PORT);
            let tailscale = probe_tailscale(self.runner.as_ref(), port);
            return Ok(self.build_status_locked(&inner, tailscale));
        }
        let requested = port.unwrap_or(DEFAULT_PORT);
        if !(1024..=65535).contains(&requested) {
            let message = "Port must be between 1024 and 65535.".to_owned();
            inner.last_error = Some(message.clone());
            return Err(message);
        }
        let listener = match tokio::net::TcpListener::bind(("0.0.0.0", requested)).await {
            Ok(listener) => listener,
            Err(error) => {
                let message = format!(
                    "Could not bind port {requested}: {error}. Choose another port (1024–65535) or close the app using it."
                );
                inner.last_error = Some(message.clone());
                return Err(message);
            }
        };
        let bound_port = match listener.local_addr() {
            Ok(address) => address.port(),
            Err(error) => {
                let message = format!("Could not read the bound address: {error}");
                inner.last_error = Some(message.clone());
                return Err(message);
            }
        };
        let auth = Arc::new(RemoteAuth::new());
        let context = Arc::new(RemoteContext::new(
            Arc::clone(&self.backend),
            Arc::clone(&auth),
            bound_port,
        ));
        let router = build_router(context);
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let service = router.into_make_service_with_connect_info::<SocketAddr>();
            if let Err(error) = axum::serve(listener, service)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await
            {
                tracing::warn!(%error, "remote control HTTP server stopped with an error");
            }
        });
        let mdns = if self.mdns_enabled {
            MdnsHandle::start(bound_port)
        } else {
            MdnsHandle::inactive(bound_port)
        };
        inner.running = Some(RunningServer {
            port: bound_port,
            auth,
            mdns,
            shutdown: Some(shutdown_tx),
            task,
            tailscale_managed: false,
        });
        inner.port = bound_port;
        inner.last_error = None;
        let tailscale = probe_tailscale(self.runner.as_ref(), bound_port);
        Ok(self.build_status_locked(&inner, tailscale))
    }

    /// Stop the server, revoke every paired session, remove the mDNS service and
    /// disable Tailscale Serve if this server enabled it. Idempotent.
    pub async fn stop(&self) -> RemoteStatus {
        let mut inner = self.inner.lock().await;
        let running = inner.running.take();
        let mut managed_port: Option<u16> = None;
        if let Some(mut running) = running {
            running.auth.revoke_all_sessions();
            running.mdns.shutdown();
            if running.tailscale_managed {
                managed_port = Some(running.port);
            }
            if let Some(sender) = running.shutdown.take() {
                let _ = sender.send(());
            }
            let mut task = running.task;
            if tokio::time::timeout(Duration::from_secs(2), &mut task)
                .await
                .is_err()
            {
                task.abort();
            }
        }
        if let Some(port) = managed_port {
            if let Err(error) = tailscale_disable(self.runner.as_ref(), port) {
                tracing::warn!(%error, "failed to disable Tailscale serve after stopping remote control");
                inner.last_error = Some(error);
            }
        }
        let port = inner.port;
        let tailscale = probe_tailscale(self.runner.as_ref(), port);
        self.build_status_locked(&inner, tailscale)
    }

    /// Rotate the six-digit pairing PIN and revoke all paired client sessions.
    pub async fn regenerate_pin(&self) -> Result<RemoteStatus, String> {
        let inner = self.inner.lock().await;
        let running = inner
            .running
            .as_ref()
            .ok_or_else(|| "Remote control is not running.".to_owned())?;
        running.auth.regenerate_pin();
        let port = running.port;
        let tailscale = probe_tailscale(self.runner.as_ref(), port);
        Ok(self.build_status_locked(&inner, tailscale))
    }

    /// Ask Tailscale to serve HTTPS on :443 for the running server's loopback
    /// port (`tailscale serve --bg --https=443 http://127.0.0.1:<port>`).
    pub async fn enable_tailscale(&self) -> Result<RemoteStatus, String> {
        let mut inner = self.inner.lock().await;
        let port = inner
            .running
            .as_ref()
            .map(|running| running.port)
            .ok_or_else(|| "Start remote control before enabling Tailscale HTTPS.".to_owned())?;
        let status = match tailscale_enable(self.runner.as_ref(), port) {
            Ok(status) => status,
            Err(message) => {
                inner.last_error = Some(message.clone());
                return Err(message);
            }
        };
        if let Some(running) = inner.running.as_mut() {
            running.tailscale_managed = true;
        }
        inner.last_error = None;
        Ok(self.build_status_locked(&inner, status))
    }

    /// Disable Tailscale Serve on :443 (`tailscale serve --https=443 off`).
    pub async fn disable_tailscale(&self) -> Result<RemoteStatus, String> {
        let mut inner = self.inner.lock().await;
        let port = inner
            .running
            .as_ref()
            .map(|running| running.port)
            .unwrap_or(inner.port);
        let status = match tailscale_disable(self.runner.as_ref(), port) {
            Ok(status) => status,
            Err(message) => {
                inner.last_error = Some(message.clone());
                return Err(message);
            }
        };
        if let Some(running) = inner.running.as_mut() {
            running.tailscale_managed = false;
        }
        inner.last_error = None;
        Ok(self.build_status_locked(&inner, status))
    }

    /// Re-probe Tailscale status and return the refreshed status.
    pub async fn refresh_tailscale(&self) -> RemoteStatus {
        let inner = self.inner.lock().await;
        let port = inner
            .running
            .as_ref()
            .map(|running| running.port)
            .unwrap_or(inner.port);
        let tailscale = probe_tailscale(self.runner.as_ref(), port);
        self.build_status_locked(&inner, tailscale)
    }

    /// App-exit cleanup: stop the HTTP server, mDNS and any Tailscale Serve rule
    /// this session enabled. Errors are logged, never propagated.
    pub async fn shutdown(&self) {
        let _ = self.stop().await;
    }
}

// ---------------------------------------------------------------------------
// Tauri IPC commands (desktop Settings → Server)
// ---------------------------------------------------------------------------

use tauri::State as TauriState;

#[tauri::command]
pub async fn remote_status(
    control: TauriState<'_, Arc<RemoteControl>>,
) -> Result<RemoteStatus, String> {
    Ok(control.status().await)
}

#[tauri::command]
pub async fn remote_start(
    control: TauriState<'_, Arc<RemoteControl>>,
    port: Option<u16>,
) -> Result<RemoteStatus, String> {
    control.start(port).await
}

#[tauri::command]
pub async fn remote_stop(
    control: TauriState<'_, Arc<RemoteControl>>,
) -> Result<RemoteStatus, String> {
    Ok(control.stop().await)
}

#[tauri::command]
pub async fn remote_regenerate_pin(
    control: TauriState<'_, Arc<RemoteControl>>,
) -> Result<RemoteStatus, String> {
    control.regenerate_pin().await
}

#[tauri::command]
pub async fn remote_tailscale_enable(
    control: TauriState<'_, Arc<RemoteControl>>,
) -> Result<RemoteStatus, String> {
    control.enable_tailscale().await
}

#[tauri::command]
pub async fn remote_tailscale_disable(
    control: TauriState<'_, Arc<RemoteControl>>,
) -> Result<RemoteStatus, String> {
    control.disable_tailscale().await
}

#[tauri::command]
pub async fn remote_tailscale_refresh(
    control: TauriState<'_, Arc<RemoteControl>>,
) -> Result<RemoteStatus, String> {
    Ok(control.refresh_tailscale().await)
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
