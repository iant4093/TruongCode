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
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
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
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{watch, Mutex};
use uuid::Uuid;

use crate::app::{
    AppRuntime, EffortTarget, ModelFallback, ModelPresetInput, PairedAction, PickerTarget,
    TitleTarget, PAIRED_ACTION_CHANGED, PAIRED_PROMPT_CHANGED, WORKER_TRANSCRIPT,
};
use crate::dto::{PickerReceipt, SendPromptResult};
use crate::questions::{PairedQuestion, QuestionAnswerInput};

mod question;

pub const DEFAULT_PORT: u16 = 38421;
pub const COOKIE_NAME: &str = "truongcode_remote";
const SESSION_TTL_SECONDS: u64 = 30 * 24 * 60 * 60;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const RATE_LIMIT_MAX_FAILURES: usize = 5;
const MDNS_SERVICE_TYPE: &str = "_http._tcp.local.";
const MDNS_HOSTNAME: &str = "truongcode.local";
/// Short timeout for the LAN reachability self-check (own `/api/health`).
const LAN_CHECK_TIMEOUT: Duration = Duration::from_millis(1200);

// ---------------------------------------------------------------------------
// Runtime abstraction (real AppRuntime in production, MockBackend in tests)
// ---------------------------------------------------------------------------

type BoxFut<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

/// A single reviewed operation on the paired desktop. An effort change on
/// a custom primary must not implicitly switch that chat back to Build.
pub enum RemoteModelChoice {
    Effort(Option<String>),
    Fallback(ModelFallback),
    Model {
        id: String,
        preset: Option<ModelPresetInput>,
    },
}

/// Minimal async surface the HTTP handlers need. Production is [`AppRuntime`];
/// tests inject an in-memory mock so no provider/config/key is required.
pub trait RemoteBackend: Send + Sync {
    fn snapshot<'a>(&'a self) -> BoxFut<'a, Value>;
    fn home_overview<'a>(&'a self) -> BoxFut<'a, Value>;
    fn pending_permissions<'a>(&'a self) -> BoxFut<'a, Vec<Value>>;
    /// Hosts without a live ordinary question source offer no remote review.
    fn pending_question<'a>(&'a self, _target: PairedAction) -> BoxFut<'a, Option<PairedQuestion>> {
        Box::pin(async { Ok(None) })
    }
    /// None represents an explicit skip, never an omitted answer field.
    fn reply_question<'a>(
        &'a self,
        _target: PairedAction,
        _id: Uuid,
        _created_at: i64,
        _answers: Option<Vec<QuestionAnswerInput>>,
    ) -> BoxFut<'a, bool> {
        Box::pin(async { Ok(false) })
    }
    fn send_prompt<'a>(
        &'a self,
        prompt: String,
        owner: EffortTarget,
        mode: AgentMode,
    ) -> BoxFut<'a, SendPromptResult>;
    fn cancel_turn<'a>(&'a self, target: PairedAction) -> BoxFut<'a, ()>;
    fn reply_permission<'a>(
        &'a self,
        request_id: String,
        decision: PermissionDecision,
    ) -> BoxFut<'a, bool>;
    fn open_session_anywhere<'a>(&'a self, session_id: String) -> BoxFut<'a, ()>;
    fn new_session<'a>(&'a self, target: PairedAction) -> BoxFut<'a, Uuid>;
    fn rename_session<'a>(&'a self, title: String, target: TitleTarget) -> BoxFut<'a, ()>;
    fn open_workspace<'a>(&'a self, path: String) -> BoxFut<'a, ()>;
    fn apply_model_choice<'a>(
        &'a self,
        target: PickerTarget,
        choice: RemoteModelChoice,
    ) -> BoxFut<'a, ()>;
    fn switch_mode<'a>(&'a self, mode: AgentMode, target: PairedAction) -> BoxFut<'a, ()>;
}

impl RemoteBackend for AppRuntime {
    fn snapshot<'a>(&'a self) -> BoxFut<'a, Value> {
        Box::pin(async move {
            let (mut snapshot, turn) = self.paired_snapshot_with_turn().await?;
            // A detached title generator can update storage without replacing
            // the displayed row. Review the same title as the project list.
            if let Some(active) = &mut snapshot.session {
                if let Some(row) = snapshot
                    .sessions
                    .iter()
                    .find(|row| row.id == active.id && row.parent_id == active.parent_id)
                {
                    active.title.clone_from(&row.title);
                }
            }
            let mut value = serde_json::to_value(snapshot)
                .map_err(|error| format!("failed to encode state: {error}"))?;
            // Local steering eligibility is not part of the paired protocol.
            if let Some(fields) = value.as_object_mut() {
                fields.remove("steer_turn_id");
            }
            if let Some(turn) = turn {
                value["active_turn_id"] = json!(turn);
            }
            // Binary attachments stay on the desktop; the remote web client
            // gets a short `[image: name]` placeholder instead of megabytes of
            // base64 on every polled state response (see the helper docs).
            redact_remote_image_parts(&mut value);
            Ok(value)
        })
    }
    fn home_overview<'a>(&'a self) -> BoxFut<'a, Value> {
        Box::pin(async move {
            let home = self.home_overview().await?;
            serde_json::to_value(home).map_err(|error| format!("failed to encode home: {error}"))
        })
    }
    fn pending_question<'a>(&'a self, target: PairedAction) -> BoxFut<'a, Option<PairedQuestion>> {
        Box::pin(async move { Ok(self.paired_question(&target).await) })
    }
    fn reply_question<'a>(
        &'a self,
        target: PairedAction,
        id: Uuid,
        created_at: i64,
        answers: Option<Vec<QuestionAnswerInput>>,
    ) -> BoxFut<'a, bool> {
        Box::pin(async move {
            self.resolve_paired_question(&target, id, created_at, answers.as_deref())
                .await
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
    fn send_prompt<'a>(
        &'a self,
        prompt: String,
        owner: EffortTarget,
        mode: AgentMode,
    ) -> BoxFut<'a, SendPromptResult> {
        Box::pin(self.send_paired_prompt(prompt, owner, mode))
    }
    fn cancel_turn<'a>(&'a self, target: PairedAction) -> BoxFut<'a, ()> {
        Box::pin(async move { self.cancel_displayed_turn(Some(&target)).await.map(|_| ()) })
    }
    fn reply_permission<'a>(
        &'a self,
        request_id: String,
        decision: PermissionDecision,
    ) -> BoxFut<'a, bool> {
        Box::pin(async move {
            // Only the desktop can check unsent drafts and paused queues.
            // Look up the exact UUID on the host even for custom paired clients.
            if decision != PermissionDecision::Deny {
                let id = Uuid::parse_str(request_id.trim())
                    .map_err(|_| "Invalid permission request ID.".to_owned())?;
                let pending = self.pending_permissions().await;
                let Some(request) = pending.iter().find(|request| request.id == id) else {
                    return Ok(false);
                };
                if desktop_review_required(request) {
                    return Err(
                        "Review this move in the desktop app so it can check unsent work."
                            .to_owned(),
                    );
                }
            }
            AppRuntime::reply_permission(self, &request_id, decision).await
        })
    }
    fn open_session_anywhere<'a>(&'a self, session_id: String) -> BoxFut<'a, ()> {
        Box::pin(async move {
            AppRuntime::open_session_anywhere(self, &session_id)
                .await
                .map(|_| ())
        })
    }
    fn new_session<'a>(&'a self, target: PairedAction) -> BoxFut<'a, Uuid> {
        Box::pin(async move {
            self.new_session_checked(Some(&target))
                .await
                .map(|detail| detail.session.id)
        })
    }
    fn rename_session<'a>(&'a self, title: String, target: TitleTarget) -> BoxFut<'a, ()> {
        Box::pin(async move { self.rename_checked(&title, Some(target)).await.map(|_| ()) })
    }
    fn open_workspace<'a>(&'a self, path: String) -> BoxFut<'a, ()> {
        Box::pin(async move { AppRuntime::open_workspace(self, &path).await.map(|_| ()) })
    }
    fn apply_model_choice<'a>(
        &'a self,
        target: PickerTarget,
        choice: RemoteModelChoice,
    ) -> BoxFut<'a, ()> {
        Box::pin(async move {
            match choice {
                RemoteModelChoice::Effort(effort) => {
                    self.select_effort(effort.as_deref(), Some(target)).await?;
                }
                RemoteModelChoice::Fallback(fallback) => {
                    if target.picker.is_none() {
                        return Err("The chat or model changed. Reopen the picker.".into());
                    }
                    self.confirm_model_fallback(&target.owner.model, &target, &fallback)
                        .await?;
                }
                RemoteModelChoice::Model { id, preset } => {
                    self.select_model(&id, preset, Some(target)).await?;
                }
            }
            Ok(())
        })
    }
    fn switch_mode<'a>(&'a self, mode: AgentMode, target: PairedAction) -> BoxFut<'a, ()> {
        Box::pin(async move { self.switch_paired_mode(mode, &target).await.map(|_| ()) })
    }
}

fn desktop_review_required(request: &PermissionRequest) -> bool {
    request.action == opencode_core::permission::PermissionAction::Subagent
        && request
            .target
            .replace('\\', "/")
            .split('/')
            .take(3)
            .eq(["session:", "", "move"])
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
            || lowered.contains("finish the running turn")
            || lowered.contains("chat changed")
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

/// Keep binary attachments on the desktop. The paired remote UI renders
/// text and tool output only, and polls this serialized snapshot regularly.
/// Replace user media with labels and keep just the text of tool results.
pub(crate) fn redact_remote_image_parts(snapshot: &mut Value) {
    let Some(messages) = snapshot.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for message in messages {
        let Some(parts) = message.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts.iter_mut() {
            let kind = match part.get("type").and_then(Value::as_str) {
                Some("image") => "image",
                Some("document") => "PDF",
                Some("recording") => {
                    // Keep even the filename and local draft proof off the paired device.
                    *part = json!({"type": "text", "text": "[recording]"});
                    continue;
                }
                Some("tool_result") => {
                    if let Some(fields) = part.as_object_mut() {
                        fields.remove("images");
                    }
                    continue;
                }
                _ => continue,
            };
            let name = part
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty());
            let label = match name {
                Some(name) => format!("[{kind}: {name}]"),
                None => format!("[{kind}]"),
            };
            *part = json!({"type": "text", "text": label});
        }
    }
}

/// Raw answers belong to the local transcript. A paired client needs the
/// status, never the tool's copy of the user's free-form response. Match the
/// result itself, since old imports can reuse call IDs and vary by role.
fn hide_question_replies(snapshot: &mut Value) {
    let Some(messages) = snapshot.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for row in messages {
        let Some(parts) = row.get_mut("parts").and_then(Value::as_array_mut) else {
            continue;
        };
        for part in parts {
            if part.get("type").and_then(Value::as_str) == Some("tool_result")
                && part
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| {
                        [
                            crate::QUESTION_TOOL_NAME,
                            "AskUserQuestion",
                            "ask_user_question",
                        ]
                        .iter()
                        .any(|alias| name.trim().eq_ignore_ascii_case(alias))
                    })
            {
                if let Some(output) = part.get_mut("output") {
                    *output = json!("[Question response hidden on paired devices]");
                }
            }
        }
    }
}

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
        let mut snapshot = self
            .backend
            .snapshot()
            .await
            .map_err(ApiError::from_backend)?;
        hide_question_replies(&mut snapshot);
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
        let question = if pending.is_empty() {
            question::visible(self, &snapshot).await
        } else {
            None
        };
        let mut response = json!({
            "snapshot": snapshot,
            "home": home,
            "pendingPermissions": pending,
        });
        if let Some(question) = question {
            response["pendingQuestion"] = json!(question);
        }
        Ok(Json(response))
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
#[serde(deny_unknown_fields)]
struct PromptBody {
    prompt: String,
    #[serde(default, deserialize_with = "present_value")]
    target: Option<Value>,
    #[serde(default, deserialize_with = "present_value")]
    mode: Option<Value>,
}

fn paired_prompt_owner(snapshot: &Value) -> Result<(EffortTarget, AgentMode), ApiError> {
    let owner = displayed_owner(snapshot, PAIRED_PROMPT_CHANGED)?;
    let mode = serde_json::from_value(snapshot["mode"].clone())
        .map_err(|_| ApiError::new(StatusCode::CONFLICT, PAIRED_PROMPT_CHANGED))?;
    Ok((owner, mode))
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
    if !crate::app::chat_window::external_text(&body.prompt) {
        return Err(ApiError::bad(
            "Enter a text prompt. Manage providers and secrets in the workbench.",
        ));
    }
    // A legacy page has no target. Capture the current chat once on receipt.
    // An incomplete or malformed supplied target must never use that fallback.
    let (owner, mode) = match (body.target, body.mode) {
        (None, None) => {
            let snapshot = ctx
                .backend
                .snapshot()
                .await
                .map_err(ApiError::from_backend)?;
            paired_prompt_owner(&snapshot)?
        }
        (Some(target), Some(mode)) if target.get("session_id").is_some() => (
            serde_json::from_value(target).map_err(|_| invalid_body())?,
            serde_json::from_value(mode).map_err(|_| invalid_body())?,
        ),
        _ => return Err(invalid_body()),
    };
    let accepted = ctx
        .backend
        .send_prompt(body.prompt, owner, mode)
        .await
        .map_err(ApiError::from_backend)?;
    let mut response = ctx.state_response().await?;
    // The displayed snapshot can already belong to a different chat.
    response.0["promptResult"] = json!(accepted);
    Ok(response)
}

// Paired controls require objects. Only legacy requests with no target
// or unexpected keys can use the owner captured on receipt.
type ActionFields = serde_json::Map<String, Value>;

fn displayed_action(snapshot: &Value) -> Result<PairedAction, ApiError> {
    let stale = || ApiError::new(StatusCode::CONFLICT, PAIRED_ACTION_CHANGED);
    let chat = displayed_owner(snapshot, PAIRED_ACTION_CHANGED)?;
    let mode = serde_json::from_value(snapshot["mode"].clone()).map_err(|_| stale())?;
    let turn: Option<Uuid> =
        serde_json::from_value(snapshot["active_turn_id"].clone()).map_err(|_| stale())?;
    if snapshot["busy"].as_bool() != Some(turn.is_some()) {
        return Err(stale());
    }
    Ok(PairedAction { chat, mode, turn })
}

async fn action_target(
    ctx: &RemoteContext,
    mut fields: ActionFields,
) -> Result<PairedAction, ApiError> {
    let target = fields.remove("target");
    if !fields.is_empty() {
        return Err(invalid_body());
    }
    match target {
        // Explicit nulls identify a new thread or an idle chat. Missing
        // fields cannot be interpreted as permission to use the current turn.
        Some(value) if value["chat"].get("session_id").is_some() && value.get("turn").is_some() => {
            serde_json::from_value(value).map_err(|_| invalid_body())
        }
        Some(_) => Err(invalid_body()),
        None => {
            let snapshot = ctx
                .backend
                .snapshot()
                .await
                .map_err(ApiError::from_backend)?;
            displayed_action(&snapshot)
        }
    }
}

async fn post_cancel(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<ActionFields>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let target = action_target(&ctx, parse_json(body)?).await?;
    if target.turn.is_none() || target.chat.session_id.is_none() {
        return Err(ApiError::new(StatusCode::CONFLICT, PAIRED_ACTION_CHANGED));
    }
    ctx.backend
        .cancel_turn(target)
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
    body: Result<Json<ActionFields>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let target = action_target(&ctx, parse_json(body)?).await?;
    let id = ctx
        .backend
        .new_session(target)
        .await
        .map_err(ApiError::from_backend)?;
    let mut response = ctx.state_response().await?;
    response.0["createdSessionId"] = json!(id);
    Ok(response)
}

const RENAME_CHANGED: &str = "The chat changed. Reopen Rename to review its current title.";

fn displayed_title(snapshot: &Value) -> Result<TitleTarget, ApiError> {
    let stale = || ApiError::new(StatusCode::CONFLICT, RENAME_CHANGED);
    let owner = displayed_owner(snapshot, RENAME_CHANGED)?;
    if snapshot["busy"].as_bool() != Some(false) {
        return Err(stale());
    }
    Ok(TitleTarget {
        created_at: None,
        workspace: owner.workspace,
        session_id: owner.session_id.ok_or_else(stale)?,
        title: snapshot["session"]["title"]
            .as_str()
            .ok_or_else(stale)?
            .to_owned(),
    })
}

async fn post_session_rename(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<ActionFields>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let mut fields = parse_json(body)?;
    let title = fields.remove("title").ok_or_else(invalid_body)?;
    let title = title.as_str().ok_or_else(invalid_body)?.trim().to_owned();
    if title.is_empty() {
        return Err(ApiError::bad("Title cannot be empty."));
    }
    // Require exactly the three TitleTarget fields, including the old
    // title even when it is blank. Never infer the owner of a partial body.
    let target = match fields.remove("target") {
        Some(value) if fields.is_empty() && value.as_object().is_some_and(|row| row.len() == 3) => {
            serde_json::from_value(value).map_err(|_| invalid_body())?
        }
        None if fields.is_empty() => {
            let snapshot = ctx
                .backend
                .snapshot()
                .await
                .map_err(ApiError::from_backend)?;
            displayed_title(&snapshot)?
        }
        _ => return Err(invalid_body()),
    };
    ctx.backend
        .rename_session(title, target)
        .await
        .map_err(|error| {
            if error == WORKER_TRANSCRIPT || error.contains("chat changed") {
                ApiError::new(StatusCode::CONFLICT, RENAME_CHANGED)
            } else if error.starts_with("Finish the running turn") {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "Finish the running turn before renaming this chat.",
                )
            } else {
                ApiError::from_backend(error)
            }
        })?;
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

fn present_value<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Effort can be reset with an explicit null, but a prompt target
    // cannot be cleared. Preserve the distinction from a missing field.
    Value::deserialize(deserializer).map(Some)
}

fn present_receipt<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct ModelBody {
    target: Option<EffortTarget>,
    #[serde(default, deserialize_with = "present_receipt")]
    picker: Option<PickerReceipt>,
    #[serde(default, deserialize_with = "present_receipt")]
    fallback: Option<ModelFallback>,
    #[serde(rename = "modelId", alias = "model_id")]
    model_id: String,
    #[serde(
        rename = "reasoningEffort",
        alias = "reasoning_effort",
        default,
        deserialize_with = "present_value"
    )]
    reasoning_effort: Option<Value>,
}

// Older paired pages omit the target. Capture it once on receipt and
// pass it through to the host so even those requests cannot cross a switch.
fn displayed_owner(snapshot: &Value, changed: &'static str) -> Result<EffortTarget, ApiError> {
    let stale = || ApiError::new(StatusCode::CONFLICT, changed);
    let session_id = match snapshot.get("session") {
        None | Some(Value::Null) => None,
        Some(session) => {
            if !session["parent_id"].is_null() {
                return Err(stale());
            }
            Some(
                session["id"]
                    .as_str()
                    .and_then(|v| Uuid::parse_str(v).ok())
                    .ok_or_else(stale)?,
            )
        }
    };
    Ok(EffortTarget {
        session_id,
        workspace: snapshot["workspace_path"]
            .as_str()
            .ok_or_else(stale)?
            .to_owned(),
        agent: snapshot["agent"].as_str().unwrap_or("build").to_owned(),
        model: snapshot["model_id"].as_str().ok_or_else(stale)?.to_owned(),
    })
}

fn model_owner(snapshot: &Value) -> Result<EffortTarget, ApiError> {
    let owner = displayed_owner(snapshot, "The active chat changed. Reopen the picker.")?;
    if snapshot["busy"].as_bool() != Some(false) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Finish the running turn first.",
        ));
    }
    Ok(owner)
}

// Only a current paired picker may pin the displayed route in place of an
// unavailable saved model. The runtime rechecks the catalog and stored row
// again before committing, including edits that have not reached this page.
fn reviewed_fallback(
    snapshot: &Value,
    owner: &EffortTarget,
    body: &ModelBody,
    fallback: &ModelFallback,
) -> bool {
    let session = &snapshot["session"];
    body.target.is_some()
        && body.picker.is_some()
        && body.reasoning_effort.is_none()
        && owner.session_id.is_some()
        && owner.agent == "build"
        && snapshot["agent"] == "build"
        && snapshot["base_model_id"] == owner.model
        && owner.model == body.model_id
        && matches!(snapshot["mode"].as_str(), Some("build" | "plan"))
        && session["mode"] == snapshot["mode"]
        && session.get("parent_id") == Some(&Value::Null)
        && fallback.created_at > 0
        && session["created_at"] == fallback.created_at
        && session["model_id"] == fallback.saved_model
        && !fallback.saved_model.trim().is_empty()
        && !fallback.provider.trim().is_empty()
        && snapshot["models"].as_array().is_some_and(|rows| {
            let mut routes = rows.iter().filter(|row| row["id"] == owner.model);
            routes
                .next()
                .is_some_and(|row| row["provider"] == fallback.provider)
                && routes.next().is_none()
                && !rows.iter().any(|row| row["id"] == fallback.saved_model)
        })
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
    let owner = model_owner(&snapshot)?;
    if body.target.as_ref().is_some_and(|target| *target != owner)
        || body.picker.as_ref().is_some_and(|expected| {
            body.target.is_none()
                || serde_json::from_value::<PickerReceipt>(snapshot["picker"].clone())
                    .ok()
                    .as_ref()
                    != Some(expected)
        })
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The active chat changed. Reopen the picker.",
        ));
    }
    if body
        .fallback
        .as_ref()
        .is_some_and(|fallback| !reviewed_fallback(&snapshot, &owner, &body, fallback))
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "The chat or model changed. Reopen the picker.",
        ));
    }
    let model = snapshot["models"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["id"].as_str() == Some(&model_id))
        })
        .ok_or_else(|| {
            ApiError::bad(format!(
                "Unknown model {}. Choose a model from the catalog.",
                model_id
            ))
        })?;
    let effort =
        match &body.reasoning_effort {
            None => None,
            Some(Value::Null) => Some("default"),
            Some(Value::String(id))
                if id == "default"
                    || opencode_core::ReasoningEffort::parse(id)
                        .is_some_and(|choice| choice.as_str() == id) =>
            {
                Some(id.as_str())
            }
            Some(_) => return Err(ApiError::bad(
                "reasoningEffort must be null, default, minimal, low, medium, high, xhigh or max.",
            )),
        };
    if let (Some(id), Some(variants)) = (effort, model["reasoning_variants"].as_array()) {
        if id != "default" && !variants.iter().any(|row| row["id"].as_str() == Some(id)) {
            return Err(ApiError::bad(
                "That reasoning effort is unavailable for this model.",
            ));
        }
    }
    let choice = match (body.fallback, effort) {
        (Some(fallback), _) => RemoteModelChoice::Fallback(fallback),
        (None, Some(id)) if owner.model == model_id => {
            RemoteModelChoice::Effort((id != "default").then(|| id.to_owned()))
        }
        (None, picked) => {
            let provider = model["provider"]
                .as_str()
                .ok_or_else(|| ApiError::bad("The selected model has no provider."))?;
            let preset = picked.map(|id| ModelPresetInput {
                workspace: owner.workspace.clone(),
                session_id: owner.session_id,
                provider: provider.to_owned(),
                effort: id.to_owned(),
            });
            RemoteModelChoice::Model {
                id: model_id,
                preset,
            }
        }
    };
    ctx.backend
        .apply_model_choice(
            PickerTarget {
                owner,
                picker: body.picker,
            },
            choice,
        )
        .await
        .map_err(ApiError::from_backend)?;
    ctx.state_response().await
}

async fn post_mode(
    State(ctx): State<Arc<RemoteContext>>,
    headers: HeaderMap,
    body: Result<Json<ActionFields>, JsonRejection>,
) -> ApiResult {
    ctx.require_auth(&headers)?;
    require_csrf(&headers)?;
    let mut body = parse_json(body)?;
    let requested = body.remove("mode").ok_or_else(invalid_body)?;
    let mode = match requested.as_str().ok_or_else(invalid_body)?.trim() {
        "build" => AgentMode::Build,
        "plan" => AgentMode::Plan,
        other => {
            return Err(ApiError::bad(format!(
                "Unknown mode `{other}`. Use build or plan."
            )))
        }
    };
    let target = action_target(&ctx, body).await?;
    ctx.backend
        .switch_mode(mode, target)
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
        .route(
            "/api/question",
            post(question::respond).layer(axum::extract::DefaultBodyLimit::max(64 * 1024)),
        )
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
#[async_trait::async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String>;
}

mod helper;
mod serve;

/// Production runner with a deadline that includes draining both pipes.
pub struct SystemRunner;

#[async_trait::async_trait]
impl CommandRunner for SystemRunner {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        let deadline = if args.contains(&"--bg") {
            Duration::from_secs(12)
        } else {
            Duration::from_secs(3)
        };
        helper::run(program, args, deadline).await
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
    /// Only a vacant slot or a rule owned by this listener may be changed.
    pub can_change_serve: bool,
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

/// Collapse whitespace and cap CLI stderr so Settings errors stay one short line.
fn brief_detail(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max {
        collapsed
    } else {
        format!("{}…", collapsed.chars().take(max).collect::<String>())
    }
}

async fn probe_tailscale(runner: &dyn CommandRunner, port: u16) -> RemoteTailscaleStatus {
    let mut status = RemoteTailscaleStatus {
        checked: true,
        ..RemoteTailscaleStatus::default()
    };
    match runner.run("tailscale", &["version"]).await {
        Err(error) => {
            tracing::debug!(%error, "Tailscale CLI could not be launched");
            status.error = Some("Tailscale CLI not found.".to_owned());
            status.guidance = Some("Install Tailscale on this computer, then refresh.".to_owned());
            return status;
        }
        Ok(output) if !output.success => {
            status.error = Some("Tailscale CLI is not available.".to_owned());
            status.guidance = Some("Install Tailscale on this computer, then refresh.".to_owned());
            return status;
        }
        Ok(_) => {}
    }
    status.available = true;
    let status_output = match runner.run("tailscale", &["status", "--json"]).await {
        Ok(output) => output,
        Err(error) => {
            tracing::debug!(%error, "Tailscale status could not be read");
            status.error = Some("Tailscale status could not be read.".to_owned());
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
        .map(|name| name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase())
        .filter(|name| serve::hostname(name));
    let tailscale_ip = self_node
        .and_then(|node| node.get("TailscaleIPs"))
        .and_then(Value::as_array)
        .and_then(|ips| {
            ips.iter()
                .filter_map(Value::as_str)
                .filter_map(|raw| raw.parse::<IpAddr>().ok())
                .next()
        })
        .map(|ip| ip.to_string());
    status.machine_name = dns_name
        .as_deref()
        .and_then(|name| name.split('.').next())
        .map(str::to_owned);
    status.tailnet_url = dns_name.as_ref().map(|name| format!("https://{name}"));
    status.tailscale_ip = tailscale_ip;
    status.connected = backend == "Running";
    if !status.connected {
        if let Some(detail) = non_empty(&status_output.stderr) {
            tracing::debug!(detail = %detail, backend = %backend, "Tailscale is not connected");
        }
        status.error = Some("Tailscale is not connected.".to_owned());
        status.guidance = Some("Open Tailscale and sign in, then refresh.".to_owned());
        return status;
    }
    let route = match status.tailnet_url.as_deref() {
        Some(url) if status_output.success => serve::current(runner, url, port).await,
        _ => serve::Route::Unverified,
    };
    match route {
        serve::Route::Vacant => status.can_change_serve = true,
        serve::Route::Exact => status.serve_enabled = true,
        serve::Route::Other => status.guidance = Some(serve::CONFLICT.to_owned()),
        serve::Route::Unverified => status.guidance = Some(serve::UNVERIFIED.to_owned()),
    }
    status
}

async fn tailscale_enable(
    runner: &dyn CommandRunner,
    port: u16,
) -> Result<RemoteTailscaleStatus, String> {
    let current = probe_tailscale(runner, port).await;
    if !current.can_change_serve {
        return Err(current
            .error
            .or(current.guidance)
            .unwrap_or_else(|| serve::EXTERNAL.to_owned()));
    }
    let target = format!("http://127.0.0.1:{port}");
    match runner
        .run(
            "tailscale",
            &["serve", "--bg", "--https=443", target.as_str()],
        )
        .await
    {
        Ok(output) if output.success => {
            let refreshed = probe_tailscale(runner, port).await;
            if !refreshed.serve_enabled || refreshed.tailnet_url != current.tailnet_url {
                return Err(serve::UNVERIFIED.to_owned());
            }
            Ok(refreshed)
        }
        Ok(output) => {
            let detail = non_empty(&output.stderr)
                .or_else(|| non_empty(&output.stdout))
                .map(|text| brief_detail(&text, 120))
                .unwrap_or_else(|| "tailscale serve failed".to_owned());
            Err(format!("Could not enable Tailscale HTTPS: {detail}"))
        }
        Err(error) => Err(format!(
            "Could not run tailscale: {}",
            brief_detail(&error, 120)
        )),
    }
}

async fn tailscale_disable(
    runner: &dyn CommandRunner,
    port: u16,
    owner: &str,
) -> Result<RemoteTailscaleStatus, String> {
    stop_serve(runner, owner, port).await?;
    let refreshed = probe_tailscale(runner, port).await;
    if refreshed.serve_enabled {
        return Err(serve::UNVERIFIED.to_owned());
    }
    Ok(refreshed)
}

async fn stop_serve(runner: &dyn CommandRunner, owner: &str, port: u16) -> Result<(), String> {
    match serve::current(runner, owner, port).await {
        serve::Route::Vacant => return Ok(()),
        serve::Route::Exact => {}
        serve::Route::Other => return Err(serve::CONFLICT.into()),
        serve::Route::Unverified => return Err(serve::UNVERIFIED.into()),
    }
    match runner
        .run("tailscale", &["serve", "--https=443", "off"])
        .await
    {
        Ok(output) if output.success => Ok(()),
        Ok(output) => {
            let detail = non_empty(&output.stderr)
                .or_else(|| non_empty(&output.stdout))
                .map(|text| brief_detail(&text, 120))
                .unwrap_or_else(|| "tailscale serve failed".to_owned());
            Err(format!("Could not disable Tailscale HTTPS: {detail}"))
        }
        Err(error) => Err(format!(
            "Could not run tailscale: {}",
            brief_detail(&error, 120)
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

/// Result of the LAN reachability self-check. `Unreachable` means the desktop
/// could not fetch its own `/api/health` through the LAN IPv4 (most likely a
/// firewall); it does not prove a phone's traffic is blocked and `Reachable`
/// does not prove the router allows phone-to-desktop traffic (Wi-Fi client
/// isolation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteLanState {
    Reachable,
    Unreachable,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteLanStatus {
    pub state: RemoteLanState,
    /// The LAN URL that was checked (`http://<ip>:<port>`), when one exists.
    pub url: Option<String>,
}

impl RemoteLanStatus {
    fn unavailable() -> Self {
        Self {
            state: RemoteLanState::Unavailable,
            url: None,
        }
    }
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
    /// LAN reachability self-check (T26); `urls.lan` remains the address shown
    /// to the user even when the check fails.
    pub lan: RemoteLanStatus,
    pub mdns: RemoteMdnsStatus,
    pub tailscale: RemoteTailscaleStatus,
    pub paired_clients: usize,
    /// Desktop-only revision of this server's display request. Replaced on
    /// restart or a successful change so delayed gestures cannot switch it.
    pub screen_revision: Option<Uuid>,
    pub keep_screen_active: bool,
    pub last_error: Option<String>,
}

// ---------------------------------------------------------------------------
// LAN IPv4 detection (T26)
// ---------------------------------------------------------------------------
//
// A phone on the same Wi-Fi can reach `http://<lan-ipv4>:<port>`. `.local`
// mDNS names fail on Android and on clients without local-network permission,
// and VPN/Tailscale tunnels must never leak into the LAN URL. Detection
// combines the OS default-route probe with interface enumeration, then filters
// with pure, unit-tested rules.

/// One IPv4 address observed on a local network interface. Plain data so the
/// selection rules can be exercised with fixtures from every OS.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InterfaceAddr {
    name: String,
    ip: Ipv4Addr,
    active: bool,
}

/// True for an address a phone on the same Wi-Fi could use: RFC 1918 private
/// unicast only. Loopback, link-local (169.254/16), CGNAT/Tailscale
/// (100.64/10), benchmark/fake-IP ranges (198.18/15), multicast and public
/// addresses are never reported as the LAN URL.
fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && octets[0] != 0
        && !(octets[0] == 100 && (64..=127).contains(&octets[1]))
        && !(octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
}

/// Interfaces that are never the Wi-Fi/Ethernet LAN: loopback, tunnels,
/// Apple Wireless Direct Link / AirDrop, bridges, VM/Docker/VPN adapters.
fn is_excluded_interface(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    // Windows still uses "Local Area Connection" for some physical NICs.
    // Match only lo/lo0/... rather than every friendly name starting with lo.
    if lower.is_empty()
        || lower
            .strip_prefix("lo")
            .is_some_and(|tail| tail.bytes().all(|c| c.is_ascii_digit()))
    {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "local area connection*",
        "utun",
        "tun",
        "tap",
        "awdl",
        "llw",
        "bridge",
        "anpi",
        "ap",
        "nan",
        "gif",
        "stf",
        "p2p",
        "vmenet",
        "vmnet",
        "vboxnet",
        "virbr",
        "veth",
        "docker",
        "br-",
        "tailscale",
        "zt",
        "ham",
        "ppp",
        "ipsec",
        "wg",
    ];
    if PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) {
        return true;
    }
    const CONTAINS: &[&str] = &[
        "vethernet",
        "hyper-v",
        "wsl",
        "virtualbox",
        "vmware",
        "tailscale",
        "zerotier",
        "wireguard",
        "wintun",
        "wi-fi direct",
        "vpn",
        "loopback",
        "bluetooth",
        "tunnel",
        "docker",
    ];
    CONTAINS.iter().any(|needle| lower.contains(needle))
}

/// Lower sorts earlier: built-in Ethernet (`en0`, `eth0`, `enp…`) first, then
/// wireless (`wlan0`, `wlp…`, Wi-Fi), then other physical adapters.
fn interface_priority(name: &str) -> u8 {
    let lower = name.trim().to_ascii_lowercase();
    if lower.starts_with("en")
        || lower.starts_with("eth")
        || lower.contains("ethernet")
        || lower.starts_with("local area connection")
    {
        0
    } else if lower.starts_with("wl")
        || lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("wireless")
    {
        1
    } else {
        2
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn push_iface(out: &mut Vec<InterfaceAddr>, name: String, active: bool, ips: Vec<Ipv4Addr>) {
    for ip in ips {
        out.push(InterfaceAddr {
            name: name.clone(),
            ip,
            active,
        });
    }
}

/// Parse macOS/BSD `ifconfig -a` output (also a Linux `ifconfig` fallback).
#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn parse_ifconfig(text: &str) -> Vec<InterfaceAddr> {
    let mut out = Vec::new();
    let mut current: Option<(String, bool, Option<bool>, Vec<Ipv4Addr>)> = None;
    for line in text.lines() {
        let header = !line.is_empty() && !line.starts_with(char::is_whitespace);
        if header {
            if let Some((name, up, status, ips)) = current.take() {
                push_iface(&mut out, name, up && status.unwrap_or(true), ips);
            }
            let name = line
                .split(':')
                .next()
                .map(str::trim)
                .unwrap_or("")
                .to_owned();
            if name.is_empty() {
                continue;
            }
            let flags = line
                .split('<')
                .nth(1)
                .and_then(|rest| rest.split('>').next())
                .unwrap_or("");
            let up = flags.split(',').any(|flag| flag == "UP");
            current = Some((name, up, None, Vec::new()));
            continue;
        }
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("inet ") {
            if let Some(ip) = rest
                .split_whitespace()
                .next()
                .and_then(|token| token.parse::<Ipv4Addr>().ok())
            {
                if let Some((_, _, _, ips)) = current.as_mut() {
                    ips.push(ip);
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("status:") {
            if let Some((_, _, status, _)) = current.as_mut() {
                *status = Some(rest.trim() == "active");
            }
        }
    }
    if let Some((name, up, status, ips)) = current.take() {
        push_iface(&mut out, name, up && status.unwrap_or(true), ips);
    }
    out
}

/// Parse `ip -4 -o addr show up` output (Linux).
#[cfg(any(target_os = "linux", test))]
fn parse_ip_addr(text: &str) -> Vec<InterfaceAddr> {
    let mut out = Vec::new();
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        // `2: enp0s3    inet 10.0.2.15/24 brd ...`
        if tokens.len() < 4 || tokens[2] != "inet" {
            continue;
        }
        let name = tokens[1].trim_end_matches(':');
        if let Some(ip) = tokens[3]
            .split('/')
            .next()
            .and_then(|token| token.parse::<Ipv4Addr>().ok())
        {
            out.push(InterfaceAddr {
                name: name.to_owned(),
                ip,
                active: true,
            });
        }
    }
    out
}

/// Parse `route -n get default` output (macOS): the `interface:` line.
#[cfg(any(target_os = "macos", test))]
fn parse_route_default_interface(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("interface:"))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// Parse `/proc/net/route` (Linux): the interface that owns the default route.
#[cfg(any(target_os = "linux", test))]
fn parse_proc_net_route(text: &str) -> Option<String> {
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 8 {
            continue;
        }
        let flags = u32::from_str_radix(fields[3], 16).unwrap_or(0);
        if fields[1] == "00000000" && fields[7] == "00000000" && flags & 0x1 != 0 {
            return Some(fields[0].to_owned());
        }
    }
    None
}

#[cfg(target_os = "macos")]
async fn system_interface_addrs() -> Vec<InterfaceAddr> {
    helper::run("/sbin/ifconfig", &["-a"], Duration::from_secs(1))
        .await
        .ok()
        .filter(|output| output.success)
        .map(|output| parse_ifconfig(&output.stdout))
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
async fn system_interface_addrs() -> Vec<InterfaceAddr> {
    if let Ok(output) = helper::run(
        "ip",
        &["-4", "-o", "addr", "show", "up"],
        Duration::from_secs(1),
    )
    .await
    {
        if output.success {
            let parsed = parse_ip_addr(&output.stdout);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    helper::run("ifconfig", &["-a"], Duration::from_secs(1))
        .await
        .ok()
        .filter(|output| output.success)
        .map(|output| parse_ifconfig(&output.stdout))
        .unwrap_or_default()
}

#[cfg(windows)]
async fn system_interface_addrs() -> Vec<InterfaceAddr> {
    tokio::task::spawn_blocking(windows_interfaces)
        .await
        .unwrap_or_default()
}

#[cfg(windows)]
fn windows_interfaces() -> Vec<InterfaceAddr> {
    // GetAdaptersAddresses exposes the friendly name, operational status
    // and adapter type without parsing localized ipconfig output.
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|adapter| {
            let IpAddr::V4(ip) = adapter.ip() else {
                return None;
            };
            Some(InterfaceAddr {
                active: adapter.is_oper_up() && !adapter.is_p2p() && !adapter.is_loopback(),
                name: adapter.name,
                ip,
            })
        })
        .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
async fn system_interface_addrs() -> Vec<InterfaceAddr> {
    Vec::new()
}

#[cfg(target_os = "macos")]
async fn default_route_interface() -> Option<String> {
    let output = helper::run(
        "/sbin/route",
        &["-n", "get", "default"],
        Duration::from_secs(1),
    )
    .await
    .ok()?;
    parse_route_default_interface(&output.stdout)
}

#[cfg(target_os = "linux")]
async fn default_route_interface() -> Option<String> {
    tokio::fs::read_to_string("/proc/net/route")
        .await
        .ok()
        .and_then(|text| parse_proc_net_route(&text))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
async fn default_route_interface() -> Option<String> {
    None
}

/// Outbound address + interface selected by the OS routing table. The UDP
/// `connect` only picks the source address; no packet is sent.
async fn default_route_probe() -> (Option<Ipv4Addr>, Option<String>) {
    let address = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .ok()
        .and_then(|socket| {
            socket.connect("8.8.8.8:80").ok()?;
            match socket.local_addr().ok()?.ip() {
                IpAddr::V4(ip) => Some(ip),
                IpAddr::V6(_) => None,
            }
        });
    (address, default_route_interface().await)
}

/// Pick the LAN IPv4 from the default route and interface table.
fn pick_lan_ipv4(
    default_ip: Option<Ipv4Addr>,
    default_iface: Option<&str>,
    addrs: &[InterfaceAddr],
) -> Option<Ipv4Addr> {
    // 1. The default-route address is the best signal — unless a VPN, Tailscale
    //    exit node or other tunnel owns the default route (or it is not RFC 1918).
    if let Some(ip) = default_ip.filter(|ip| is_usable_lan_ipv4(*ip)) {
        match default_iface {
            Some(name) if !is_excluded_interface(name) => return Some(ip),
            Some(_) => {}
            None => {
                // A source address alone cannot distinguish a private VPN
                // route from a LAN. Require an active adapter when the OS
                // doesn't supply a route name, including on Windows.
                if addrs
                    .iter()
                    .any(|addr| addr.ip == ip && addr.active && !is_excluded_interface(&addr.name))
                {
                    return Some(ip);
                }
            }
        }
    }
    // 2. Fall back to the interface table: active RFC 1918 addresses on real
    //    interfaces only, built-in Ethernet first, then wireless.
    let mut candidates: Vec<(u8, &str, Ipv4Addr)> = addrs
        .iter()
        .filter(|addr| {
            addr.active && is_usable_lan_ipv4(addr.ip) && !is_excluded_interface(&addr.name)
        })
        .map(|addr| (interface_priority(&addr.name), addr.name.as_str(), addr.ip))
        .collect();
    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    candidates.first().map(|(_, _, ip)| *ip)
}

/// Detect the LAN IPv4 a phone on the same Wi-Fi should use.
async fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    let ((default_ip, default_iface), addrs) =
        tokio::join!(default_route_probe(), system_interface_addrs());
    pick_lan_ipv4(default_ip, default_iface.as_deref(), &addrs)
}

/// LAN reachability self-check: request the server's own public `/api/health`
/// through the LAN IPv4 (the same path a phone takes), with a short timeout.
/// Success proves the listener is bound and reachable on the LAN address; it
/// cannot prove the router allows phone-to-computer traffic (Wi-Fi client
/// isolation) or that the phone's local-network permission is granted.
async fn probe_lan_health(ip: &str, port: u16, timeout: Duration) -> bool {
    let Ok(addr) = format!("{ip}:{port}").parse::<SocketAddr>() else {
        return false;
    };
    let attempt = async {
        let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
        let request =
            format!("GET /api/health HTTP/1.1\r\nHost: {ip}:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut response = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) => break,
                Ok(read) => {
                    response.extend_from_slice(&chunk[..read]);
                    if response.len() >= 2048 {
                        break;
                    }
                }
                Err(_) => return None,
            }
        }
        let text = String::from_utf8_lossy(&response);
        Some(text.starts_with("HTTP/1.1 200") || text.starts_with("HTTP/1.0 200"))
    };
    matches!(tokio::time::timeout(timeout, attempt).await, Ok(Some(true)))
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
    lan_ip: Option<&str>,
    mdns_active: bool,
    tailscale: &RemoteTailscaleStatus,
    pin: Option<&str>,
) -> RemoteUrls {
    let loopback = format!("http://127.0.0.1:{port}");
    let lan = lan_ip.map(|ip| format!("http://{ip}:{port}"));
    let mdns = Some(format!("http://{MDNS_HOSTNAME}:{port}"));
    let tailscale_url = tailscale
        .serve_enabled
        .then(|| tailscale.tailnet_url.clone())
        .flatten();
    // A stored Tailscale IP is only reachable while the tailnet is connected;
    // the CLI still reports `Self.TailscaleIPs` when the daemon is stopped.
    let direct_tailscale = if tailscale.connected {
        tailscale
            .tailscale_ip
            .as_ref()
            .and_then(|ip| ip.parse::<IpAddr>().ok())
            .map(|ip| format!("http://{}", SocketAddr::new(ip, port)))
    } else {
        None
    };
    // T26: phones on the same Wi-Fi reach the LAN IPv4 address; `.local` mDNS
    // names fail on Android and on clients without local-network permission.
    // Order: Tailscale HTTPS (off-LAN, encrypted) → LAN IPv4 → direct Tailscale
    // IP → mDNS (secondary convenience) → loopback.
    let preferred_base = tailscale_url
        .clone()
        .or_else(|| lan.clone())
        .or_else(|| direct_tailscale.clone())
        .or_else(|| mdns_active.then(|| format!("http://{MDNS_HOSTNAME}:{port}")))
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
    screen_revision: Uuid,
    screen_hold: Option<crate::activity::ScreenHold>,
    auth: Arc<RemoteAuth>,
    mdns: MdnsHandle,
    shutdown: Option<watch::Sender<bool>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    tailscale_managed: Option<String>,
}

struct RemoteInner {
    retired: bool,
    running: Option<RunningServer>,
    port: u16,
    last_error: Option<String>,
    /// IPv4 address last reported as the LAN URL (kept so `urls.lan`, the
    /// preferred URL and the self-check result always describe the same IP).
    lan_ip: Option<String>,
    /// Result of the last LAN `/api/health` self-check.
    lan_check: RemoteLanStatus,
}

impl RemoteInner {
    fn screen_target(
        &mut self,
        revision: Uuid,
        enable: bool,
    ) -> Result<&mut RunningServer, String> {
        self.running
            .as_mut()
            .filter(|active| {
                active.screen_revision == revision && active.screen_hold.is_some() != enable
            })
            .ok_or_else(|| "Remote control changed. Refresh its status and try again.".to_owned())
    }
}

struct BoundListeners {
    ipv4: tokio::net::TcpListener,
    ipv6: Option<tokio::net::TcpListener>,
    port: u16,
}

/// Bind the remote server on all interfaces: IPv4 `0.0.0.0` first (the address
/// the LAN URL uses), then best-effort IPv6 `[::]` so `.local` clients that
/// prefer AAAA records and native IPv6 clients work too. IPv6 is optional:
/// systems where the port is already reserved for the IPv4 socket simply skip
/// it and never fail the bind.
async fn bind_remote_listeners(port: u16) -> std::io::Result<BoundListeners> {
    let ipv4 = tokio::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await?;
    let bound_port = ipv4.local_addr()?.port();
    let ipv6 = tokio::net::TcpListener::bind((Ipv6Addr::UNSPECIFIED, bound_port))
        .await
        .ok();
    Ok(BoundListeners {
        ipv4,
        ipv6,
        port: bound_port,
    })
}

fn spawn_http_server(
    listener: tokio::net::TcpListener,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let service = router.into_make_service_with_connect_info::<SocketAddr>();
        if let Err(error) = axum::serve(listener, service)
            .with_graceful_shutdown(async move {
                let _ = shutdown.wait_for(|stop| *stop).await;
            })
            .await
        {
            tracing::warn!(%error, "remote control HTTP server stopped with an error");
        }
    })
}

// A cancellation request only schedules the future for destruction.
// Wait for the HTTP task to drop its listener before reporting stopped.
async fn finish_http_server(mut task: tokio::task::JoinHandle<()>) {
    if tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .is_err()
    {
        task.abort();
        let _ = task.await;
    }
}

/// Detect the LAN IPv4 and run the self-check against `port`.
async fn probe_lan_status(port: u16) -> (Option<String>, RemoteLanStatus) {
    match detect_lan_ipv4().await {
        Some(ip) => {
            let ip_text = ip.to_string();
            let url = format!("http://{ip_text}:{port}");
            let reachable = probe_lan_health(&ip_text, port, LAN_CHECK_TIMEOUT).await;
            (
                Some(ip_text),
                RemoteLanStatus {
                    state: if reachable {
                        RemoteLanState::Reachable
                    } else {
                        RemoteLanState::Unreachable
                    },
                    url: Some(url),
                },
            )
        }
        None => (None, RemoteLanStatus::unavailable()),
    }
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
                retired: false,
                running: None,
                port: DEFAULT_PORT,
                last_error: None,
                lan_ip: None,
                lan_check: RemoteLanStatus::unavailable(),
            }),
        }
    }

    fn build_status_locked(
        &self,
        inner: &RemoteInner,
        mut tailscale: RemoteTailscaleStatus,
    ) -> RemoteStatus {
        if let Some(running) = &inner.running {
            if tailscale.serve_enabled {
                tailscale.can_change_serve = running.tailscale_managed.is_some()
                    && running.tailscale_managed == tailscale.tailnet_url;
                if !tailscale.can_change_serve {
                    tailscale.guidance = Some(serve::EXTERNAL.into());
                }
            }
            let pin = running.auth.pin();
            let mdns_status = running.mdns.status();
            let urls = build_urls(
                running.port,
                inner.lan_ip.as_deref(),
                mdns_status.active,
                &tailscale,
                Some(&pin),
            );
            let qr_svg = urls.preferred_pairing_url.as_deref().and_then(make_qr_svg);
            RemoteStatus {
                running: true,
                port: running.port,
                pairing_code: Some(pin),
                qr_svg,
                urls,
                lan: inner.lan_check.clone(),
                mdns: mdns_status,
                tailscale,
                paired_clients: running.auth.paired_clients(),
                screen_revision: Some(running.screen_revision),
                keep_screen_active: running.screen_hold.is_some(),
                last_error: inner.last_error.clone(),
            }
        } else {
            let urls = build_urls(inner.port, inner.lan_ip.as_deref(), false, &tailscale, None);
            RemoteStatus {
                running: false,
                port: inner.port,
                pairing_code: None,
                qr_svg: None,
                urls,
                lan: RemoteLanStatus::unavailable(),
                mdns: RemoteMdnsStatus {
                    active: false,
                    hostname: MDNS_HOSTNAME.to_owned(),
                    url: None,
                    warning: None,
                },
                tailscale,
                paired_clients: 0,
                screen_revision: None,
                keep_screen_active: false,
                last_error: inner.last_error.clone(),
            }
        }
    }

    /// Current status. Probes Tailscale (bounded asynchronous CLI calls) and
    /// never returns a PIN unless the server is running. Re-detects the LAN
    /// IPv4 and re-runs the LAN self-check on every call so a network change
    /// (Wi-Fi switch, VPN, firewall) is reflected after a refresh.
    pub async fn status(&self) -> RemoteStatus {
        let mut inner = self.inner.lock().await;
        if inner.retired {
            return self.build_status_locked(&inner, RemoteTailscaleStatus::default());
        }
        let running_port = inner.running.as_ref().map(|running| running.port);
        let port = running_port.unwrap_or(inner.port);
        let (lan_ip, lan_check) = match running_port {
            Some(running_port) => probe_lan_status(running_port).await,
            None => (
                detect_lan_ipv4().await.map(|ip| ip.to_string()),
                RemoteLanStatus::unavailable(),
            ),
        };
        inner.lan_ip = lan_ip;
        inner.lan_check = lan_check;
        let tailscale = probe_tailscale(self.runner.as_ref(), port).await;
        self.build_status_locked(&inner, tailscale)
    }

    /// Start the server on all interfaces (`0.0.0.0:<port>` plus best-effort
    /// `[::]:<port>`, default 38421) with a fresh PIN, then self-check the LAN
    /// `/api/health` URL.
    pub async fn start(&self, port: Option<u16>) -> Result<RemoteStatus, String> {
        self.start_with(port, bind_remote_listeners).await
    }

    // Keep validation and lifecycle management independent of who owns the
    // socket before startup. Tests can pass already-bound ephemeral sockets
    // through this same path without releasing their port between two binds.
    async fn start_with<F>(
        &self,
        port: Option<u16>,
        bind: impl FnOnce(u16) -> F,
    ) -> Result<RemoteStatus, String>
    where
        F: std::future::Future<Output = std::io::Result<BoundListeners>>,
    {
        let mut inner = self.inner.lock().await;
        if inner.retired {
            return Err("Remote control is shutting down.".to_owned());
        }
        if inner.running.is_some() {
            let port = inner
                .running
                .as_ref()
                .map(|running| running.port)
                .unwrap_or(DEFAULT_PORT);
            let tailscale = probe_tailscale(self.runner.as_ref(), port).await;
            return Ok(self.build_status_locked(&inner, tailscale));
        }
        let requested = port.unwrap_or(DEFAULT_PORT);
        if !(1024..=65535).contains(&requested) {
            let message = "Port must be between 1024 and 65535.".to_owned();
            inner.last_error = Some(message.clone());
            return Err(message);
        }
        let listeners = match bind(requested).await {
            Ok(listeners) => listeners,
            Err(error) => {
                let message = format!(
                    "Could not bind port {requested}: {error}. Choose another port (1024–65535) or close the app using it."
                );
                inner.last_error = Some(message.clone());
                return Err(message);
            }
        };
        let bound_port = listeners.port;
        let auth = Arc::new(RemoteAuth::new());
        let context = Arc::new(RemoteContext::new(
            Arc::clone(&self.backend),
            Arc::clone(&auth),
            bound_port,
        ));
        let router = build_router(context);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks = vec![spawn_http_server(
            listeners.ipv4,
            router.clone(),
            shutdown_rx.clone(),
        )];
        if let Some(ipv6) = listeners.ipv6 {
            tasks.push(spawn_http_server(ipv6, router, shutdown_rx));
        }
        let mdns = if self.mdns_enabled {
            MdnsHandle::start(bound_port)
        } else {
            MdnsHandle::inactive(bound_port)
        };
        // Self-check the exact URL a phone on the same Wi-Fi would open, before
        // reporting the server as ready.
        let (lan_ip, lan_check) = probe_lan_status(bound_port).await;
        inner.running = Some(RunningServer {
            port: bound_port,
            screen_revision: Uuid::new_v4(),
            screen_hold: None,
            auth,
            mdns,
            shutdown: Some(shutdown_tx),
            tasks,
            tailscale_managed: None,
        });
        inner.port = bound_port;
        inner.last_error = None;
        inner.lan_ip = lan_ip;
        inner.lan_check = lan_check;
        let tailscale = probe_tailscale(self.runner.as_ref(), bound_port).await;
        Ok(self.build_status_locked(&inner, tailscale))
    }

    /// Stop the server, revoke every paired session, remove the mDNS service and
    /// disable Tailscale Serve if this server enabled it. Idempotent.
    pub async fn stop(&self) -> RemoteStatus {
        let mut inner = self.inner.lock().await;
        if inner.retired {
            return self.build_status_locked(&inner, RemoteTailscaleStatus::default());
        }
        self.stop_running(&mut inner).await;
        let port = inner.port;
        inner.lan_ip = detect_lan_ipv4().await.map(|ip| ip.to_string());
        inner.lan_check = RemoteLanStatus::unavailable();
        let tailscale = probe_tailscale(self.runner.as_ref(), port).await;
        self.build_status_locked(&inner, tailscale)
    }

    /// App exit only needs a final ownership check before removing a managed
    /// route. Avoid ordinary version, connectivity and post-action probes.
    async fn stop_running(&self, inner: &mut RemoteInner) {
        let Some(mut running) = inner.running.take() else {
            return;
        };
        // Release before potentially slow network and mDNS cleanup.
        running.screen_hold.take();
        running.auth.revoke_all_sessions();
        if let Some(sender) = running.shutdown.take() {
            let _ = sender.send(true);
        }
        // Unregistering mDNS can block for more than a second. It and
        // managed Serve cleanup can run while the HTTP tasks drain.
        let runner = self.runner.clone();
        let managed = running.tailscale_managed;
        let port = running.port;
        let mut mdns = running.mdns;
        let cleanup = tokio::spawn(async move {
            let unregister = tokio::task::spawn_blocking(move || mdns.shutdown());
            let serve = if let Some(owner) = managed {
                stop_serve(runner.as_ref(), &owner, port).await
            } else {
                Ok(())
            };
            unregister
                .await
                .map_err(|_| "Remote control cleanup was interrupted.".to_owned())?;
            serve
        });
        for task in running.tasks {
            finish_http_server(task).await;
        }
        match cleanup.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, "failed to disable Tailscale serve after stopping remote control");
                inner.last_error = Some(error);
            }
            Err(_) => {
                tracing::warn!("remote control cleanup was interrupted");
                inner.last_error = Some("Remote control cleanup was interrupted.".to_owned());
            }
        }
    }

    async fn set_screen_active(
        &self,
        revision: Uuid,
        enable: bool,
        acquire: impl Future<Output = Result<crate::activity::ScreenHold, String>>,
    ) -> Result<RemoteStatus, String> {
        let hold = if enable {
            // Main-thread exit also takes the server mutex. Never hold it
            // while awaiting a UI-thread operation.
            self.inner.lock().await.screen_target(revision, enable)?;
            Some(acquire.await?)
        } else {
            None
        };
        {
            let mut inner = self.inner.lock().await;
            let running = inner.screen_target(revision, enable)?;
            running.screen_hold = hold;
            running.screen_revision = Uuid::new_v4();
        }
        Ok(self.status().await)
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
        let tailscale = probe_tailscale(self.runner.as_ref(), port).await;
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
        let status = match tailscale_enable(self.runner.as_ref(), port).await {
            Ok(status) => status,
            Err(message) => {
                inner.last_error = Some(message.clone());
                return Err(message);
            }
        };
        if let Some(running) = inner.running.as_mut() {
            running.tailscale_managed = status.tailnet_url.clone();
        }
        inner.last_error = None;
        Ok(self.build_status_locked(&inner, status))
    }

    /// Disable Tailscale Serve on :443 (`tailscale serve --https=443 off`).
    pub async fn disable_tailscale(&self) -> Result<RemoteStatus, String> {
        let mut inner = self.inner.lock().await;
        if inner.retired {
            return Err("Remote control is shutting down.".to_owned());
        }
        let running = inner.running.as_ref().ok_or(serve::EXTERNAL)?;
        let owner = running
            .tailscale_managed
            .as_deref()
            .ok_or(serve::EXTERNAL)?;
        let status = match tailscale_disable(self.runner.as_ref(), running.port, owner).await {
            Ok(status) => status,
            Err(message) => {
                inner.last_error = Some(message.clone());
                return Err(message);
            }
        };
        if let Some(running) = inner.running.as_mut() {
            running.tailscale_managed = None;
        }
        inner.last_error = None;
        Ok(self.build_status_locked(&inner, status))
    }

    /// Re-probe Tailscale status and return the refreshed status.
    pub async fn refresh_tailscale(&self) -> RemoteStatus {
        let inner = self.inner.lock().await;
        if inner.retired {
            return self.build_status_locked(&inner, RemoteTailscaleStatus::default());
        }
        let port = inner
            .running
            .as_ref()
            .map(|running| running.port)
            .unwrap_or(inner.port);
        let tailscale = probe_tailscale(self.runner.as_ref(), port).await;
        self.build_status_locked(&inner, tailscale)
    }

    /// App-exit cleanup: stop the HTTP server, mDNS and any Tailscale Serve rule
    /// this session enabled. Errors are logged, never propagated.
    pub async fn shutdown(&self) {
        let mut inner = self.inner.lock().await;
        inner.retired = true;
        self.stop_running(&mut inner).await;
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
pub async fn remote_set_screen_active<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    control: TauriState<'_, Arc<RemoteControl>>,
    revision: Uuid,
    enable: bool,
) -> Result<RemoteStatus, String> {
    control
        .set_screen_active(revision, enable, crate::activity::request_screen(app))
        .await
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
pub(crate) mod tests;

#[cfg(test)]
mod windows_lan_tests {
    use super::*;

    fn adapter(name: &str, ip: Ipv4Addr, active: bool) -> InterfaceAddr {
        InterfaceAddr {
            name: name.into(),
            ip,
            active,
        }
    }

    #[test]
    fn windows_route_requires_an_active_physical_adapter() {
        let route = Ipv4Addr::new(10, 90, 0, 4);
        let wired = Ipv4Addr::new(192, 168, 10, 2);
        let wireless = Ipv4Addr::new(192, 168, 20, 3);
        let mut addrs = vec![
            adapter("Local Area Connection", wired, true),
            adapter("Wi-Fi", wireless, true),
            adapter("Ethernet 2", route, false),
        ];
        assert_eq!(pick_lan_ipv4(Some(route), None, &addrs), Some(wired));
        assert_eq!(pick_lan_ipv4(Some(wired), None, &addrs), Some(wired));
        addrs.push(adapter("Ethernet", route, true));
        assert_eq!(pick_lan_ipv4(Some(route), None, &addrs), Some(route));
        assert_eq!(pick_lan_ipv4(Some(wireless), None, &addrs), Some(wireless));
    }

    #[test]
    fn windows_private_route_without_a_verified_adapter_is_not_advertised() {
        let ip = Ipv4Addr::new(10, 1, 1, 1);
        assert_eq!(pick_lan_ipv4(Some(ip), None, &[]), None);
        for name in [
            "vEthernet (WSL)",
            "vEthernet (Default Switch)",
            "Local Area Connection* 10",
            "TAP-Windows Adapter V9",
            "Microsoft Wi-Fi Direct Virtual Adapter",
            "Wintun Userspace Tunnel",
            "Corporate VPN",
            "Loopback Pseudo-Interface 1",
            "Tailscale",
        ] {
            assert_eq!(
                pick_lan_ipv4(Some(ip), None, &[adapter(name, ip, true)]),
                None,
                "{name}"
            );
        }
    }
}
