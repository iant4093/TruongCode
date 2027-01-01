//! T14 tests: remote auth / CSRF / rate limit / REST contract / allowlists /
//! pending permission capture payload / mDNS config / Tailscale parsing +
//! command construction / QR / start-stop lifecycle. No real network, keys or
//! Tailscale required: HTTP is exercised in-process against a mock backend and
//! Tailscale through an injected command runner.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use tower::ServiceExt;

use super::*;

#[path = "remote_tests/question.rs"]
mod paired_question;
#[path = "remote_tests/screen.rs"]
mod screen;

// ---------------------------------------------------------------------------
// Image attachment redaction
// ---------------------------------------------------------------------------

#[test]
fn remote_snapshot_omits_pdf_and_tool_image_bytes_but_preserves_tool_output() {
    let mut snapshot = json!({"messages":[
        {"parts":[{"type":"document","name":"report.pdf","media_type":"application/pdf","data":"PDF_PAYLOAD"},
                  {"type":"document","data":"OTHER_PAYLOAD"}]},
        {"parts":[{"type":"tool_result","call_id":"call","output":"image inspected","images":[{"data":"IMAGE_PAYLOAD"}]}]}
    ]});
    super::redact_remote_image_parts(&mut snapshot);
    assert_eq!(
        snapshot,
        json!({"messages":[
            {"parts":[{"type":"text","text":"[PDF: report.pdf]"},{"type":"text","text":"[PDF]"}]},
            {"parts":[{"type":"tool_result","call_id":"call","output":"image inspected"}]}
        ]})
    );
}

#[test]
fn paired_remote_never_receives_recording_data_or_history_proofs() {
    let mut snapshot = json!({"messages":[{"parts":[
        {"type":"recording","name":"voice.wav","media_type":"audio/wav","data":"BODY"},
        {"type":"recording","name":"clip.webm","size":42,"sha256":"HASH"}
    ]}]});
    super::redact_remote_image_parts(&mut snapshot);
    assert_eq!(
        snapshot,
        json!({"messages":[{"parts":[
            {"type":"text","text":"[recording]"}, {"type":"text","text":"[recording]"}
        ]}]})
    );
}

#[test]
fn remote_snapshot_replaces_image_bytes_with_short_text_placeholders() {
    let mut snapshot = json!({
        "messages": [
            {
                "id": "m1",
                "role": "user",
                "parts": [
                    {"type": "text", "text": "look"},
                    {
                        "type": "image",
                        "media_type": "image/png",
                        "data": "iVBORw0KGgo=",
                        "name": "red.png"
                    },
                    {"type": "image", "media_type": "image/jpeg", "data": "/9j/4AAQ"}
                ]
            },
            {"id": "m2", "role": "assistant", "parts": [{"type": "text", "text": "ok"}]}
        ]
    });
    super::redact_remote_image_parts(&mut snapshot);
    assert_eq!(
        snapshot["messages"][0]["parts"][0],
        json!({"type": "text", "text": "look"})
    );
    assert_eq!(
        snapshot["messages"][0]["parts"][1],
        json!({"type": "text", "text": "[image: red.png]"})
    );
    assert_eq!(
        snapshot["messages"][0]["parts"][2],
        json!({"type": "text", "text": "[image]"})
    );
    assert_eq!(
        snapshot["messages"][1]["parts"][0],
        json!({"type": "text", "text": "ok"})
    );
    let rendered = snapshot.to_string();
    assert!(!rendered.contains("iVBORw0KGgo="));
    assert!(!rendered.contains("/9j/4AAQ"));
    assert!(!rendered.contains("\"type\":\"image\""));

    // Missing keys and unexpected shapes never panic.
    let mut odd = json!({"messages": [{"role": "user"}, "not-an-object"], "other": 1});
    super::redact_remote_image_parts(&mut odd);
    assert_eq!(odd["other"], json!(1));
    let mut empty = json!({});
    super::redact_remote_image_parts(&mut empty);
    assert_eq!(empty, json!({}));
}

// ---------------------------------------------------------------------------
// Mock runtime backend
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MockState {
    last_picker: Option<PickerReceipt>,
    calls: Vec<(String, Value)>,
    snapshot: Value,
    home: Value,
    pending: Vec<Value>,
    busy_error: Option<String>,
    permission_result: bool,
    permission_result_set: bool,
}

struct MockBackend {
    state: Mutex<MockState>,
}

impl MockBackend {
    fn new() -> Arc<Self> {
        let state = MockState {
            last_picker: None,
            calls: Vec::new(),
            snapshot: json!({
                "workspace_path": "/work/current",
                "model_id": "m1",
                "mode": "build",
                "busy": false,
                "models": [{"id": "m1", "provider": "meta"}, {"id": "m2", "provider": "openai"}],
                "sessions": [],
                "messages": []
            }),
            home: json!({
                "workspace_path": "/work/current",
                "projects": [
                    {"path": "/work/current", "name": "current"},
                    {"path": "/work/other", "name": "other"}
                ],
                "sessions": []
            }),
            pending: vec![json!({
                "id": "11111111-1111-4111-8111-111111111111",
                "sessionId": "22222222-2222-4222-8222-222222222222",
                "session_id": "22222222-2222-4222-8222-222222222222",
                "action": "edit",
                "target": "src/main.rs",
                "description": "Edit main"
            })],
            busy_error: None,
            permission_result: true,
            permission_result_set: true,
        };
        Arc::new(Self {
            state: Mutex::new(state),
        })
    }

    fn record(&self, name: &str, payload: Value) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .push((name.to_owned(), payload));
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .clone()
    }

    fn set_busy_error(&self, message: Option<&str>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .busy_error = message.map(str::to_owned);
    }

    fn set_permission_result(&self, result: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.permission_result = result;
        state.permission_result_set = true;
    }

    fn call_names(&self) -> Vec<String> {
        self.calls().into_iter().map(|(name, _)| name).collect()
    }
}

impl RemoteBackend for MockBackend {
    fn snapshot<'a>(&'a self) -> BoxFut<'a, Value> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot
                .clone())
        })
    }
    fn home_overview<'a>(&'a self) -> BoxFut<'a, Value> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .home
                .clone())
        })
    }
    fn pending_permissions<'a>(&'a self) -> BoxFut<'a, Vec<Value>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending
                .clone())
        })
    }
    fn send_prompt<'a>(
        &'a self,
        prompt: String,
        owner: EffortTarget,
        mode: AgentMode,
    ) -> BoxFut<'a, SendPromptResult> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(error) = state.busy_error.clone() {
                return Err(error);
            }
            if paired_prompt_owner(&state.snapshot).ok().as_ref() != Some(&(owner.clone(), mode)) {
                return Err(PAIRED_PROMPT_CHANGED.into());
            }
            state.calls.push(("send_prompt".to_owned(), json!(prompt)));
            state.snapshot["busy"] = json!(true);
            state.snapshot["active_turn_id"] = json!(Uuid::new_v4());
            let receipt = SendPromptResult {
                turn_id: None,
                session_id: owner.session_id.unwrap_or_else(Uuid::new_v4),
                created_workspace: owner.session_id.is_none().then_some(owner.workspace),
                created_session_at: owner.session_id.is_none().then_some(1234),
            };
            if receipt.created_workspace.is_some() {
                state.snapshot["session"] = json!({"id":receipt.session_id, "parent_id":null, "created_at":receipt.created_session_at});
            }
            Ok(receipt)
        })
    }
    fn cancel_turn<'a>(&'a self, target: PairedAction) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if target.turn.is_none() || displayed_action(&state.snapshot).ok() != Some(target) {
                return Err(PAIRED_ACTION_CHANGED.into());
            }
            state.calls.push(("cancel_turn".to_owned(), json!({})));
            state.snapshot["busy"] = json!(false);
            state.snapshot["active_turn_id"] = Value::Null;
            Ok(())
        })
    }
    fn reply_permission<'a>(
        &'a self,
        request_id: String,
        decision: PermissionDecision,
    ) -> BoxFut<'a, bool> {
        Box::pin(async move {
            self.record(
                "reply_permission",
                json!({"requestId": request_id, "decision": decision}),
            );
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let result = if state.permission_result_set {
                state.permission_result
            } else {
                true
            };
            if result {
                state.pending.clear();
            }
            Ok(result)
        })
    }
    fn open_session_anywhere<'a>(&'a self, session_id: String) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("open_session_anywhere", json!(session_id));
            Ok(())
        })
    }
    fn new_session<'a>(&'a self, target: PairedAction) -> BoxFut<'a, Uuid> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if displayed_action(&state.snapshot).ok() != Some(target) {
                return Err(PAIRED_ACTION_CHANGED.into());
            }
            let id = Uuid::new_v4();
            state.snapshot["session"] = json!({"id":id, "title":"", "parent_id":null});
            state.snapshot["busy"] = json!(false);
            state.snapshot["active_turn_id"] = Value::Null;
            state.calls.push(("new_session".to_owned(), json!({})));
            Ok(id)
        })
    }
    fn rename_session<'a>(&'a self, title: String, target: TitleTarget) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if displayed_title(&state.snapshot).ok() != Some(target) {
                return Err(RENAME_CHANGED.into());
            }
            state
                .calls
                .push(("rename_session".to_owned(), json!(title)));
            state.snapshot["session"]["title"] = json!(title);
            Ok(())
        })
    }
    fn open_workspace<'a>(&'a self, path: String) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("open_workspace", json!(path));
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot["workspace_path"] = json!(path);
            Ok(())
        })
    }
    fn apply_model_choice<'a>(
        &'a self,
        target: PickerTarget,
        choice: RemoteModelChoice,
    ) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!(model_owner(&state.snapshot).ok(), Some(target.owner));
            state.last_picker = target.picker;
            let effort = match choice {
                RemoteModelChoice::Model { id, preset } => {
                    state.calls.push(("set_model".into(), json!(id)));
                    state.snapshot["model_id"] = json!(id);
                    preset.map(|input| (input.effort != "default").then_some(input.effort))
                }
                RemoteModelChoice::Fallback(fallback) => {
                    state.calls.push((
                        "confirm_model_fallback".into(),
                        json!([fallback.saved_model, fallback.created_at, fallback.provider]),
                    ));
                    state.snapshot["session"]["model_id"] = state.snapshot["model_id"].clone();
                    None
                }
                RemoteModelChoice::Effort(value) => Some(value),
            };
            if let Some(value) = effort {
                state
                    .calls
                    .push(("set_reasoning_effort".into(), json!(value)));
                state.snapshot["reasoning_effort"] = json!(value);
            }
            Ok(())
        })
    }
    fn switch_mode<'a>(&'a self, mode: AgentMode, target: PairedAction) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if (mode == AgentMode::Build && target.turn.is_some())
                || displayed_action(&state.snapshot).ok() != Some(target)
            {
                return Err(PAIRED_ACTION_CHANGED.into());
            }
            state.calls.push(("switch_mode".to_owned(), json!(mode)));
            state.snapshot["mode"] = json!(mode);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// Test harness: router + cookie helpers
// ---------------------------------------------------------------------------

struct TestApp {
    router: Router,
    auth: Arc<RemoteAuth>,
    backend: Arc<MockBackend>,
}

fn test_app() -> TestApp {
    let backend = MockBackend::new();
    let auth = Arc::new(RemoteAuth::new());
    let ctx = Arc::new(RemoteContext::new(
        backend.clone(),
        Arc::clone(&auth),
        DEFAULT_PORT,
    ));
    TestApp {
        router: build_router(ctx),
        auth,
        backend,
    }
}

pub(crate) async fn raw_send(
    router: &Router,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value, String) {
    let mut builder = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body = match body {
        Some(value) => Body::from(value.to_string()),
        None => Body::empty(),
    };
    let request = builder.body(body).expect("request builds");
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status();
    let response_headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 2_000_000)
        .await
        .expect("body readable");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, response_headers, value, text)
}

fn auth_headers(token: &str) -> Vec<(String, String)> {
    vec![(
        header::COOKIE.as_str().to_owned(),
        format!("{COOKIE_NAME}={token}"),
    )]
}

pub(crate) fn csrf_headers(token: &str) -> Vec<(String, String)> {
    let mut headers = auth_headers(token);
    headers.push(("x-tc-remote".to_owned(), "1".to_owned()));
    headers.push((
        header::CONTENT_TYPE.as_str().to_owned(),
        "application/json".to_owned(),
    ));
    headers
}

async fn login(app: &TestApp) -> (String, HeaderMap) {
    let pin = app.auth.pin();
    let (status, headers, body, _) = raw_send(
        &app.router,
        "POST",
        "/api/auth",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(json!({ "pin": pin })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login body: {body}");
    let set_cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let token = set_cookie
        .split(';')
        .next()
        .unwrap_or("")
        .strip_prefix(&format!("{COOKIE_NAME}="))
        .unwrap_or("")
        .to_owned();
    assert!(!token.is_empty(), "login sets a cookie");
    (token, headers)
}

async fn get(router: &Router, path: &str, token: &str) -> (StatusCode, Value) {
    let (status, _, body, _) = raw_send(router, "GET", path, &auth_headers(token), None).await;
    (status, body)
}

async fn post(router: &Router, path: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let (status, _, value, _) =
        raw_send(router, "POST", path, &csrf_headers(token), Some(body)).await;
    (status, value)
}

// ---------------------------------------------------------------------------
// Auth unit tests
// ---------------------------------------------------------------------------

#[test]
fn pin_is_six_digits_and_verifies_in_constant_time_helper() {
    let auth = RemoteAuth::new();
    let pin = auth.pin();
    assert_eq!(pin.len(), 6);
    assert!(pin.chars().all(|ch| ch.is_ascii_digit()));
    assert!(auth.verify_pin(&pin));
    assert!(auth.verify_pin(&format!(" {pin} ")));
    let wrong = format!("{:06}", (pin.parse::<u32>().unwrap_or(0) + 1) % 1_000_000);
    assert!(!auth.verify_pin(&wrong));
    assert!(!auth.verify_pin(""));
    assert!(!auth.verify_pin("12345"));
    assert!(!auth.verify_pin("abcdef"));
    assert!(!auth.verify_pin(&format!("{pin}0")));
    assert!(constant_time_eq(b"123456", b"123456"));
    assert!(!constant_time_eq(b"123456", b"123457"));
    assert!(!constant_time_eq(b"123456", b"12345"));
}

#[test]
fn sessions_issue_validate_revoke_and_regenerate_clears_clients() {
    let auth = RemoteAuth::new();
    let first = auth.issue_session();
    let second = auth.issue_session();
    assert_ne!(first, second);
    assert_eq!(first.len(), 64, "256-bit random token");
    assert!(auth.validate_session(&first));
    assert!(auth.validate_session(&second));
    assert_eq!(auth.paired_clients(), 2);
    auth.revoke_session(&first);
    assert!(!auth.validate_session(&first));
    assert_eq!(auth.paired_clients(), 1);
    let old_pin = auth.pin();
    let next_pin = auth.regenerate_pin();
    assert_ne!(old_pin, next_pin);
    assert_eq!(next_pin.len(), 6);
    assert!(
        !auth.validate_session(&second),
        "PIN rotation revokes all sessions"
    );
    assert_eq!(auth.paired_clients(), 0);
    auth.revoke_all_sessions();
}

#[test]
fn rate_limit_blocks_after_five_failures_for_sixty_seconds() {
    let auth = RemoteAuth::new();
    let client = Some(std::net::IpAddr::V4(std::net::Ipv4Addr::new(
        192, 168, 1, 5,
    )));
    for _ in 0..5 {
        assert!(auth.attempt_allowed(client).is_ok());
        auth.record_failure(client);
    }
    let retry = auth
        .attempt_allowed(client)
        .expect_err("sixth attempt is blocked");
    assert!((1..=60).contains(&retry));
    // Other client IPs are unaffected.
    let other = Some(std::net::IpAddr::V4(std::net::Ipv4Addr::new(
        192, 168, 1, 6,
    )));
    assert!(auth.attempt_allowed(other).is_ok());
    // A success clears the failing client's window.
    auth.record_success(client);
    assert!(auth.attempt_allowed(client).is_ok());
}

// ---------------------------------------------------------------------------
// Public surface + auth / CSRF / rate-limit HTTP tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn public_endpoints_health_static_and_auth_status() {
    let app = test_app();
    let (status, headers, body, _) = raw_send(&app.router, "GET", "/api/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["app"], json!("truongcode"));
    assert_eq!(body["version"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN), None);
    let pin = app.auth.pin();
    assert!(
        !body.to_string().contains(&pin),
        "health never exposes the PIN"
    );

    let (status, _, status_body, _) =
        raw_send(&app.router, "GET", "/api/auth/status", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(status_body, json!({ "authenticated": false }));
    assert!(!status_body.to_string().contains(&pin));

    for path in [
        "/",
        "/index.html",
        "/app.js",
        "/styles.css",
        "/manifest.webmanifest",
    ] {
        let (status, _, _, text) = raw_send(&app.router, "GET", path, &[], None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(!text.is_empty());
    }
    let (status, headers, _, _) = raw_send(&app.router, "GET", "/icon.png", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
}

#[tokio::test]
async fn protected_routes_and_fallback_require_auth_and_never_leak_data() {
    let app = test_app();
    for (method, path, body) in [
        ("GET", "/api/state", None),
        ("POST", "/api/prompt", Some(json!({"prompt": "hi"}))),
        ("GET", "/api/does-not-exist", None),
        ("GET", "/whatever", None),
    ] {
        let headers = match method {
            "POST" => vec![
                ("content-type".to_owned(), "application/json".to_owned()),
                ("x-tc-remote".to_owned(), "1".to_owned()),
            ],
            _ => vec![],
        };
        let (status, _, value, _) = raw_send(&app.router, method, path, &headers, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_eq!(value["error"], json!("Not paired."));
        assert!(!value.to_string().contains("/work/current"));
        assert!(
            app.backend.calls().is_empty(),
            "unauthenticated call never reaches runtime"
        );
    }
}

#[tokio::test]
async fn login_incorrect_pin_401_then_correct_sets_strict_httponly_cookie() {
    let app = test_app();
    let pin = app.auth.pin();
    let (status, headers, body, text) = raw_send(
        &app.router,
        "POST",
        "/api/auth",
        &[("content-type".to_owned(), "application/json".to_owned())],
        Some(json!({ "pin": "000000" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], json!("Incorrect pairing code."));
    assert!(!text.contains(&pin), "error never echoes the real PIN");
    assert!(headers.get(header::SET_COOKIE).is_none());

    let (token, headers) = login(&app).await;
    let cookie = headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
    assert!(cookie.contains("Path=/"));
    assert!(cookie.contains("Max-Age=2592000"));
    let (status, body) = get(&app.router, "/api/auth/status", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "authenticated": true }));
    let (status, body) = get(&app.router, "/api/state", &token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["pendingPermissions"][0]["id"],
        json!("11111111-1111-4111-8111-111111111111")
    );
}

#[tokio::test]
async fn malformed_login_bodies_are_clean_400_json() {
    let app = test_app();
    let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    let (status, _, body, _) = raw_send(
        &app.router,
        "POST",
        "/api/auth",
        &headers,
        Some(json!({"nope": 1})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("Invalid JSON body."));
    let (status, _, body, _) = raw_send(
        &app.router,
        "POST",
        "/api/auth",
        &headers,
        Some(json!({"pin": 123456})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("Invalid JSON body."));
}

#[tokio::test]
async fn failed_pin_attempts_rate_limit_returns_429_with_retry_after() {
    let app = test_app();
    let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    let pin = app.auth.pin();
    let wrong = format!("{:06}", (pin.parse::<u32>().unwrap_or(0) + 1) % 1_000_000);
    for attempt in 0..5 {
        let (status, _, body, _) = raw_send(
            &app.router,
            "POST",
            "/api/auth",
            &headers,
            Some(json!({"pin": wrong})),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
        assert_eq!(body["error"], json!("Incorrect pairing code."));
    }
    let (status, response_headers, body, _) = raw_send(
        &app.router,
        "POST",
        "/api/auth",
        &headers,
        Some(json!({"pin": pin})),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(body["retryAfterSeconds"].as_u64().unwrap_or(0) >= 1);
    assert!(response_headers.get(header::RETRY_AFTER).is_some());
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .to_lowercase()
        .contains("too many"));
}

#[tokio::test]
async fn success_resets_failed_attempt_window() {
    let app = test_app();
    let headers = vec![("content-type".to_owned(), "application/json".to_owned())];
    let pin = app.auth.pin();
    let wrong = format!("{:06}", (pin.parse::<u32>().unwrap_or(0) + 1) % 1_000_000);
    for _ in 0..4 {
        let (status, _, _, _) = raw_send(
            &app.router,
            "POST",
            "/api/auth",
            &headers,
            Some(json!({"pin": wrong})),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, _, _, _) = raw_send(
        &app.router,
        "POST",
        "/api/auth",
        &headers,
        Some(json!({"pin": pin})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // After success, the window is cleared; another failure is 401, not 429.
    let (status, _, _, _) = raw_send(
        &app.router,
        "POST",
        "/api/auth",
        &headers,
        Some(json!({"pin": wrong})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn logout_revokes_the_session_and_clears_cookie() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let (status, value) = post(&app.router, "/api/auth/logout", &token, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    let (status, _, _, _) = raw_send(
        &app.router,
        "POST",
        "/api/auth/logout",
        &csrf_headers(&token),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "revoked token no longer authenticates"
    );
    let (status, _) = get(&app.router, "/api/state", &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn csrf_header_and_json_content_type_are_required_on_mutations() {
    let app = test_app();
    let (token, _) = login(&app).await;
    // Cookie only: forbidden.
    let (status, _, body, _) = raw_send(
        &app.router,
        "POST",
        "/api/prompt",
        &auth_headers(&token),
        Some(json!({"prompt":"hi"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"].as_str().unwrap_or("").contains("X-TC-Remote"));
    // Header but wrong content type.
    let headers = vec![
        (
            header::COOKIE.as_str().to_owned(),
            format!("{COOKIE_NAME}={token}"),
        ),
        ("x-tc-remote".to_owned(), "1".to_owned()),
        ("content-type".to_owned(), "text/plain".to_owned()),
    ];
    let (status, _, body, _) = raw_send(
        &app.router,
        "POST",
        "/api/prompt",
        &headers,
        Some(json!({"prompt":"hi"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .contains("Content-Type"));
    // Wrong marker value.
    let headers = vec![
        (
            header::COOKIE.as_str().to_owned(),
            format!("{COOKIE_NAME}={token}"),
        ),
        ("x-tc-remote".to_owned(), "0".to_owned()),
        ("content-type".to_owned(), "application/json".to_owned()),
    ];
    let (status, _, _, _) = raw_send(
        &app.router,
        "POST",
        "/api/prompt",
        &headers,
        Some(json!({"prompt":"hi"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        app.backend.calls().is_empty(),
        "blocked CSRF attempts never reach runtime"
    );
    // Protected setup shortcuts never enter the literal paired chat path.
    for prompt in [
        " /SECRET=fixture-value",
        "/connect fixture-value",
        "bad\0text",
    ] {
        let (status, body) =
            post(&app.router, "/api/prompt", &token, json!({"prompt":prompt})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!body.to_string().contains("fixture-value"));
    }
    assert!(app.backend.calls().is_empty());
    // Correct headers succeed.
    let (status, body) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt": "hello"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(app.backend.call_names(), vec!["send_prompt"]);
    // Unknown protected route is a JSON 404 for a paired caller.
    let (status, _, body, _) =
        raw_send(&app.router, "GET", "/api/nope", &auth_headers(&token), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Not found."));
}

// ---------------------------------------------------------------------------
// REST contract + actions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn state_returns_exact_three_keys_with_pending_permission_shape() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let (status, body) = get(&app.router, "/api/state", &token).await;
    assert_eq!(status, StatusCode::OK);
    let object = body.as_object().expect("state object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec!["home", "pendingPermissions", "snapshot"]);
    assert_eq!(body["snapshot"]["workspace_path"], json!("/work/current"));
    assert_eq!(body["home"]["projects"].as_array().map(Vec::len), Some(2));
    let pending = &body["pendingPermissions"][0];
    assert_eq!(pending["id"], json!("11111111-1111-4111-8111-111111111111"));
    assert_eq!(
        pending["sessionId"],
        json!("22222222-2222-4222-8222-222222222222")
    );
    assert_eq!(
        pending["session_id"],
        json!("22222222-2222-4222-8222-222222222222")
    );
    assert_eq!(pending["action"], json!("edit"));
    assert_eq!(pending["target"], json!("src/main.rs"));
    assert_eq!(pending["description"], json!("Edit main"));
    // The pairing PIN is never in any API response.
    let pin = app.auth.pin();
    assert!(!body.to_string().contains(&pin));
}

#[tokio::test]
async fn prompt_validation_busy_and_state() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let (status, body) = post(&app.router, "/api/prompt", &token, json!({"prompt": "   "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("Prompt cannot be empty."));
    assert!(app.backend.calls().is_empty());
    let (status, body) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt": "Fix the test"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["snapshot"]["busy"], json!(true));
    assert_eq!(
        app.backend.calls()[0],
        ("send_prompt".to_owned(), json!("Fix the test"))
    );
    // Backend busy error maps to 409 with a JSON error.
    app.backend.set_busy_error(Some(
        "a turn is already running for this workspace; wait for it to finish or cancel it first",
    ));
    let (status, body) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt": "Another"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .contains("already running"));
    app.backend.set_busy_error(None);
    let (status, body) = post(&app.router, "/api/cancel", &token, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["snapshot"]["busy"], json!(false));
    assert!(app.backend.call_names().contains(&"cancel_turn".to_owned()));
}

#[test]
fn only_chat_moves_require_desktop_state_before_approval() {
    let mut request = PermissionRequest {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        action: opencode_core::permission::PermissionAction::Subagent,
        target: "session://move/chat/review".into(),
        description: None,
    };
    assert!(desktop_review_required(&request));
    request.target = request.target.replace('/', "\\");
    assert!(desktop_review_required(&request));
    for target in [
        "session://rename/chat",
        "session://worktree_remove/review",
        "general",
    ] {
        request.target = target.into();
        assert!(!desktop_review_required(&request));
    }
}

#[tokio::test]
async fn permission_decisions_validate_and_report_stale_requests() {
    let app = test_app();
    let (token, _) = login(&app).await;
    for (input, expected) in [
        ("allow", json!("allow")),
        ("allow_always", json!("allow_always")),
        ("deny", json!("deny")),
    ] {
        let (status, body) = post(
            &app.router,
            "/api/permission",
            &token,
            json!({"requestId": "req-1", "decision": input}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["pendingPermissions"], json!([]));
        let calls = app.backend.calls();
        let (_, payload) = calls.last().expect("call recorded");
        assert_eq!(payload["requestId"], json!("req-1"));
        assert_eq!(payload["decision"], expected);
    }
    let (status, body) = post(
        &app.router,
        "/api/permission",
        &token,
        json!({"requestId": "req-1", "decision": "maybe"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .contains("Unknown permission decision"));
    // Backend says false (already resolved): 409.
    app.backend.set_permission_result(false);
    let (status, body) = post(
        &app.router,
        "/api/permission",
        &token,
        json!({"requestId": "stale", "decision": "deny"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .contains("no longer pending"));
}

#[tokio::test]
async fn session_open_new_rename_and_mode_actions() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let (status, _) = post(
        &app.router,
        "/api/session/open",
        &token,
        json!({"sessionId": "sess-123"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(&app.router, "/api/session/new", &token, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(
        &app.router,
        "/api/session/rename",
        &token,
        json!({"title": "New title"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post(
        &app.router,
        "/api/session/rename",
        &token,
        json!({"title": "  "}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("Title cannot be empty."));
    let (status, _) = post(
        &app.router,
        "/api/session/open",
        &token,
        json!({"sessionId": ""}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let calls = app.backend.calls();
    assert_eq!(
        calls[0],
        ("open_session_anywhere".to_owned(), json!("sess-123"))
    );
    assert_eq!(calls[1], ("new_session".to_owned(), json!({})));
    assert_eq!(calls[2], ("rename_session".to_owned(), json!("New title")));
    // Mode: build / plan only; explore is rejected.
    let (status, _) = post(&app.router, "/api/mode", &token, json!({"mode": "plan"})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(&app.router, "/api/mode", &token, json!({"mode": "build"})).await;
    assert_eq!(status, StatusCode::OK);
    for bad in ["explore", "fast", ""] {
        let (status, _) = post(&app.router, "/api/mode", &token, json!({"mode": bad})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "mode {bad}");
    }
    let modes: Vec<Value> = app
        .backend
        .calls()
        .into_iter()
        .filter(|(name, _)| name == "switch_mode")
        .map(|(_, value)| value)
        .collect();
    assert_eq!(modes, vec![json!("plan"), json!("build")]);
}

#[tokio::test]
async fn project_open_allowlist_only_current_or_home_projects() {
    let app = test_app();
    let (token, _) = login(&app).await;
    // Empty path is a validation error; arbitrary/non-allowlisted paths are 403.
    let (status, _) = post(
        &app.router,
        "/api/project/open",
        &token,
        json!({"path": "  "}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for bad in ["/etc", "/work/current/../secret", "/work/unknown"] {
        let (status, body) = post(
            &app.router,
            "/api/project/open",
            &token,
            json!({"path": bad}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "path {bad:?} => {body}");
        assert!(!app
            .backend
            .call_names()
            .contains(&"open_workspace".to_owned()));
    }
    // A Home project is allowed.
    let (status, body) = post(
        &app.router,
        "/api/project/open",
        &token,
        json!({"path": "/work/other"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["snapshot"]["workspace_path"], json!("/work/other"));
    // The new current workspace is allowed (even though it is also in Home here).
    let (status, _) = post(
        &app.router,
        "/api/project/open",
        &token,
        json!({"path": "/work/other"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(
        &app.router,
        "/api/project/open",
        &token,
        json!({"path": "/work/current"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        app.backend
            .call_names()
            .iter()
            .filter(|name| *name == "open_workspace")
            .count(),
        3
    );
}

#[tokio::test]
async fn picker_owner_phone_rejects_stale_or_partial_receipts_before_forwarding() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let target =
        json!({"workspace":"/work/current","agent":"build","model":"m1","session_id":null});
    let receipt = json!({"owner":"a".repeat(64),"catalog":"b".repeat(64)});
    app.backend.state.lock().unwrap().snapshot["picker"] = receipt.clone();
    for invalid in [
        json!({"modelId":"m2","picker":receipt}),
        json!({"modelId":"m2","picker":{"owner":"c".repeat(64),"catalog":receipt["catalog"]},"target":target}),
        json!({"modelId":"m2","picker":{"owner":receipt["owner"],"catalog":"d".repeat(64)},"target":target}),
    ] {
        let (status, _) = post(&app.router, "/api/model", &token, invalid).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    for partial in [
        json!(null),
        json!({"catalog":receipt["catalog"]}),
        json!({"owner":true}),
    ] {
        let (status, _) = post(
            &app.router,
            "/api/model",
            &token,
            json!({"modelId":"m2","picker":partial,"target":target}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert!(app.backend.calls().is_empty());
    let (status, answer) = post(
        &app.router,
        "/api/model",
        &token,
        json!({"modelId":"m2","picker":receipt,"target":target}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(app.backend.call_names(), vec!["set_model"]);
    assert_eq!(
        json!(app.backend.state.lock().unwrap().last_picker),
        receipt
    );
    let (status, _) = post(&app.router, "/api/model", &token, json!({"modelId":"m1"})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(app.backend.state.lock().unwrap().last_picker.is_none());
}

#[tokio::test]
async fn paired_fallback_requires_the_reviewed_chat_route_and_receipt_without_effort() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let chat = Uuid::new_v4();
    let picker = json!({"owner":"a".repeat(64),"catalog":"b".repeat(64)});
    let target =
        json!({"workspace":"/work/current","agent":"build","model":"m1","session_id":chat});
    let fallback = json!({"created_at":42,"saved_model":"private-old-model","provider":"meta"});
    let request = json!({"modelId":"m1","target":target,"picker":picker,"fallback":fallback});
    {
        let mut state = app.backend.state.lock().unwrap();
        state.snapshot["picker"] = picker.clone();
        state.snapshot["agent"] = json!("build");
        state.snapshot["base_model_id"] = json!("m1");
        state.snapshot["session"] = json!({
            "id":chat,"model_id":"private-old-model","created_at":42,"parent_id":null,"mode":"build"
        });
        state.snapshot["reasoning_effort"] = json!("high");
    }
    for (field, value) in [
        ("target", Value::Null),
        (
            "picker",
            json!({"owner":"a".repeat(64),"catalog":"d".repeat(64)}),
        ),
        (
            "picker",
            json!({"owner":"c".repeat(64),"catalog":"b".repeat(64)}),
        ),
        ("reasoningEffort", Value::Null),
        ("reasoning_effort", json!("default")),
        ("modelId", json!("m2")),
        ("modelId", json!(" m1")),
    ] {
        let mut stale = request.clone();
        stale[field] = value;
        let (status, error) = post(&app.router, "/api/model", &token, stale).await;
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        assert!(!error.to_string().contains("private-old-model"));
    }
    for field in ["target", "picker"] {
        let mut missing = request.clone();
        missing.as_object_mut().unwrap().remove(field);
        let (status, _) = post(&app.router, "/api/model", &token, missing).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    for (key, value) in [
        ("saved_model", json!("other")),
        ("created_at", json!(41)),
        ("provider", json!("other")),
    ] {
        let mut stale = request.clone();
        stale["fallback"][key] = value;
        let (status, _) = post(&app.router, "/api/model", &token, stale).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    for malformed in [
        Value::Null,
        json!({"created_at":42}),
        json!({"saved_model":"private-old-model","created_at":"42","provider":"meta"}),
        json!({"saved_model":"private-old-model","created_at":42,"provider":"meta","extra":true}),
    ] {
        let mut incorrect = request.clone();
        incorrect["fallback"] = malformed;
        let (status, error) = post(&app.router, "/api/model", &token, incorrect).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!error.to_string().contains("private-old-model"));
    }
    let original = app.backend.state.lock().unwrap().snapshot.clone();
    for (path, value) in [
        ("/busy", json!(true)),
        ("/workspace_path", json!("/moved")),
        ("/session/id", json!(Uuid::new_v4())),
        ("/session/parent_id", json!(Uuid::new_v4())),
        ("/session/created_at", json!(43)),
        ("/session/mode", json!("plan")),
        ("/base_model_id", json!("m2")),
        ("/models/0/provider", json!("rerouted")),
        ("/models/1/id", json!("private-old-model")),
        ("/models/1/id", json!("m1")),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(path).unwrap() = value;
        app.backend.state.lock().unwrap().snapshot = changed;
        let (status, _) = post(&app.router, "/api/model", &token, request.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
    }
    app.backend.state.lock().unwrap().snapshot = original;
    assert!(app.backend.calls().is_empty());
    let (status, answer) = post(&app.router, "/api/model", &token, request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["snapshot"]["session"]["model_id"], "m1");
    assert_eq!(answer["snapshot"]["reasoning_effort"], "high");
    assert_eq!(json!(app.backend.state.lock().unwrap().last_picker), picker);
    let (status, _) = post(&app.router, "/api/model", &token, request).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        app.backend.calls(),
        vec![(
            "confirm_model_fallback".into(),
            json!(["private-old-model", 42, "meta"])
        )]
    );
}

#[tokio::test]
async fn model_validation_effort_values_and_update_functional() {
    let app = test_app();
    let (token, _) = login(&app).await;
    // Unknown model rejected before any runtime mutation.
    let (status, body) = post(
        &app.router,
        "/api/model",
        &token,
        json!({"modelId": "nope"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .contains("Unknown model"));
    assert!(app.backend.calls().is_empty());
    // Invalid effort rejected before set_model too.
    let (status, _) = post(
        &app.router,
        "/api/model",
        &token,
        json!({"modelId": "m2", "reasoningEffort": "turbo"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(app.backend.calls().is_empty());
    // Valid model only.
    let (status, body) = post(&app.router, "/api/model", &token, json!({"modelId": "m2"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["snapshot"]["model_id"], json!("m2"));
    assert_eq!(app.backend.call_names(), vec!["set_model"]);
    // Valid model + explicit effort.
    let (status, _) = post(
        &app.router,
        "/api/model",
        &token,
        json!({"modelId": "m1", "reasoningEffort": "high"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        app.backend.calls().last().map(|(_, v)| v.clone()),
        Some(json!("high"))
    );
    // "default" and null both map to no effort (None).
    for effort in [json!("default"), Value::Null] {
        let (status, _) = post(
            &app.router,
            "/api/model",
            &token,
            json!({"modelId": "m1", "reasoningEffort": effort}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let efforts: Vec<Value> = app
        .backend
        .calls()
        .into_iter()
        .filter(|(name, _)| name == "set_reasoning_effort")
        .map(|(_, value)| value)
        .collect();
    assert_eq!(efforts, vec![json!("high"), json!(null), json!(null)]);
}

// ---------------------------------------------------------------------------
// QR, URLs, mDNS config
// ---------------------------------------------------------------------------

#[test]
fn qr_svg_and_pairing_url_use_fragment_not_query() {
    let url = pair_url("http://truongcode.local:38421", "482913");
    assert_eq!(url, "http://truongcode.local:38421/#pair=482913");
    assert!(!url.contains("?pair"));
    let svg = make_qr_svg(&url).expect("QR generates");
    assert!(svg.contains("<svg"));
    assert!(svg.contains("</svg>"));
    assert!(svg.len() > 500);
    let tailscale = pair_url("https://machine.tailnet.ts.net/", "000123");
    assert_eq!(tailscale, "https://machine.tailnet.ts.net/#pair=000123");
}

#[test]
fn mdns_config_advertises_truongcode_local_http_on_bound_port() {
    let inactive = MdnsHandle::inactive(38421);
    let status = inactive.status();
    assert!(!status.active);
    assert_eq!(status.hostname, "truongcode.local");
    assert_eq!(status.url.as_deref(), Some("http://truongcode.local:38421"));
    assert!(status.warning.is_none());
    assert_eq!(MDNS_SERVICE_TYPE, "_http._tcp.local.");
    assert!(MdnsHandle::instance_name().starts_with("truongcode-"));
    assert!(MdnsHandle::instance_name().len() <= "truongcode-".len() + 24);
}

#[test]
fn urls_prefer_tailscale_then_lan_then_direct_tailscale_then_mdns_then_loopback() {
    let mut ts = RemoteTailscaleStatus {
        available: true,
        connected: true,
        machine_name: Some("machine".to_owned()),
        tailnet_url: Some("https://machine.tailnet.ts.net".to_owned()),
        tailscale_ip: Some("100.64.0.9".to_owned()),
        serve_enabled: true,
        ..RemoteTailscaleStatus::default()
    };
    let urls = build_urls(38421, Some("192.168.1.192"), true, &ts, Some("123456"));
    assert_eq!(
        urls.tailscale.as_deref(),
        Some("https://machine.tailnet.ts.net")
    );
    assert_eq!(
        urls.direct_tailscale.as_deref(),
        Some("http://100.64.0.9:38421")
    );
    assert_eq!(urls.loopback, "http://127.0.0.1:38421");
    assert_eq!(urls.mdns.as_deref(), Some("http://truongcode.local:38421"));
    assert_eq!(
        urls.preferred_pairing_url.as_deref(),
        Some("https://machine.tailnet.ts.net/#pair=123456")
    );
    assert_eq!(urls.lan.as_deref(), Some("http://192.168.1.192:38421"));

    // T26: without Tailscale Serve the LAN IPv4 wins over mDNS, even while
    // mDNS is active. Phones on the same Wi-Fi can always reach an IP address;
    // `.local` fails on Android and without local-network permission.
    ts.serve_enabled = false;
    let urls = build_urls(38421, Some("192.168.1.192"), true, &ts, Some("654321"));
    assert_eq!(
        urls.preferred_pairing_url.as_deref(),
        Some("http://192.168.1.192:38421/#pair=654321")
    );
    assert!(
        !urls
            .preferred_pairing_url
            .as_deref()
            .unwrap_or("")
            .contains("truongcode.local"),
        "the QR must never target `.local` while a LAN IPv4 exists"
    );
    // mDNS stays listed as a secondary URL and is only the fallback.
    assert_eq!(urls.mdns.as_deref(), Some("http://truongcode.local:38421"));

    // LAN missing → direct Tailscale IP beats mDNS.
    let urls = build_urls(38421, None, true, &ts, Some("654321"));
    assert_eq!(
        urls.preferred_pairing_url.as_deref(),
        Some("http://100.64.0.9:38421/#pair=654321")
    );
    // A disconnected Tailscale daemon still reports its old IP; it must never
    // be offered as a URL or preferred target while disconnected.
    let mut disconnected = ts.clone();
    disconnected.connected = false;
    let urls = build_urls(38421, None, true, &disconnected, Some("654321"));
    assert!(urls.direct_tailscale.is_none());
    assert_eq!(
        urls.preferred_pairing_url.as_deref(),
        Some("http://truongcode.local:38421/#pair=654321")
    );
    // LAN + Tailscale IP missing → active mDNS, then loopback when mDNS is off.
    ts.tailscale_ip = None;
    let urls = build_urls(38421, None, true, &ts, Some("654321"));
    assert_eq!(
        urls.preferred_pairing_url.as_deref(),
        Some("http://truongcode.local:38421/#pair=654321")
    );
    let urls = build_urls(38421, None, false, &ts, Some("654321"));
    assert_eq!(
        urls.preferred_pairing_url.as_deref(),
        Some("http://127.0.0.1:38421/#pair=654321")
    );
    let urls = build_urls(38421, Some("192.168.1.192"), true, &ts, None);
    assert!(urls.preferred_pairing_url.is_none());
}

#[test]
fn qr_payload_is_the_preferred_lan_pairing_url_not_mdns() {
    let ts = RemoteTailscaleStatus {
        tailscale_ip: Some("100.64.0.9".to_owned()),
        ..RemoteTailscaleStatus::default()
    };
    let urls = build_urls(38421, Some("192.168.1.192"), true, &ts, Some("482913"));
    let preferred = urls.preferred_pairing_url.clone().expect("pairing url");
    assert_eq!(preferred, "http://192.168.1.192:38421/#pair=482913");
    let svg = make_qr_svg(&preferred).expect("QR generates");
    assert!(svg.contains("<svg") && svg.contains("</svg>") && svg.len() > 500);
    // Deterministic: the exact SVG emitted for the preferred URL is what the
    // status carries, and it differs from a `.local` QR.
    assert_eq!(Some(svg.clone()), make_qr_svg(&preferred));
    assert_ne!(
        Some(svg),
        make_qr_svg("http://truongcode.local:38421/#pair=482913")
    );
}

// ---------------------------------------------------------------------------
// T26 — LAN IPv4 detection + self-check
// ---------------------------------------------------------------------------

fn iface(name: &str, ip: &str, active: bool) -> InterfaceAddr {
    InterfaceAddr {
        name: name.to_owned(),
        ip: ip.parse().expect("fixture ip"),
        active,
    }
}

const MAC_IFCONFIG: &str = "lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> mtu 16384
\tinet 127.0.0.1 netmask 0xff000000
\tinet6 ::1 prefixlen 128
en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tether aa:bb:cc:dd:ee:ff
\tinet 192.168.1.192 netmask 0xffffff00 broadcast 192.168.1.255
\tmedia: autoselect
\tstatus: active
awdl0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tinet 169.254.12.34 netmask 0xffff0000 broadcast 169.254.255.255
\tstatus: active
bridge0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tinet 192.168.64.1 netmask 0xffffff00 broadcast 192.168.64.255
\tstatus: active
utun3: flags=8051<UP,POINTOPOINT,RUNNING,MULTICAST> mtu 1500
\tinet 100.64.0.9 --> 100.64.0.9 netmask 0xffffffff
en1: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tinet 10.1.2.3 netmask 0xffffff00 broadcast 10.1.2.255
\tstatus: active
en5: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tinet 10.0.0.7 netmask 0xffffff00 broadcast 10.0.0.255
\tstatus: inactive
";

#[test]
fn lan_ip_filter_accepts_only_private_unicast() {
    for good in ["192.168.1.192", "10.0.0.5", "172.16.4.2", "172.31.255.254"] {
        let ip: Ipv4Addr = good.parse().expect("ipv4 fixture");
        assert!(
            is_usable_lan_ipv4(ip),
            "{good} should be a usable LAN address"
        );
    }
    for bad in [
        "127.0.0.1",
        "169.254.10.2",
        "100.64.0.9",
        "100.100.1.1",
        "100.127.255.254",
        "8.8.8.8",
        "172.32.0.1",
        "192.0.2.10",
        "198.18.0.1",
        "198.19.5.4",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
    ] {
        let ip: Ipv4Addr = bad.parse().expect("ipv4 fixture");
        assert!(
            !is_usable_lan_ipv4(ip),
            "{bad} must never be reported as LAN"
        );
    }
}

#[test]
fn lan_interface_filter_excludes_tunnels_virtual_and_vpn_adapters() {
    for excluded in [
        "lo0",
        "utun3",
        "utun10",
        "awdl0",
        "llw0",
        "bridge0",
        "anpi0",
        "ap1",
        "nan0",
        "gif0",
        "stf0",
        "vmenet0",
        "vmnet8",
        "vboxnet0",
        "virbr0",
        "veth12ab",
        "docker0",
        "br-1234",
        "tailscale0",
        "zt0",
        "ham0",
        "ppp0",
        "ipsec0",
        "wg0",
        "Ethernet adapter vEthernet (Default Switch)",
        "Unknown adapter Tailscale",
    ] {
        assert!(
            is_excluded_interface(excluded),
            "{excluded} must be excluded"
        );
    }
    for allowed in [
        "en0",
        "en1",
        "eth0",
        "enp0s3",
        "wlan0",
        "wlp2s0",
        "Wi-Fi",
        "Ethernet adapter Ethernet",
        "Wireless LAN adapter Wi-Fi",
    ] {
        assert!(!is_excluded_interface(allowed), "{allowed} must be allowed");
    }
}

#[test]
fn parse_ifconfig_fixture_picks_en0_over_tunnels_link_local_bridges_and_inactive_aliases() {
    let addrs = parse_ifconfig(MAC_IFCONFIG);
    assert!(addrs
        .iter()
        .any(|a| a.name == "en0" && a.ip == Ipv4Addr::new(192, 168, 1, 192) && a.active));
    assert!(addrs.iter().any(|a| a.name == "en5" && !a.active));
    assert!(addrs.iter().all(|a| !a.ip.is_loopback() || a.name == "lo0"));

    // No default-route info: en0 (built-in Ethernet) wins over en1; link-local
    // awdl0, the bridge and the Tailscale/CGNAT utun are ignored.
    assert_eq!(
        pick_lan_ipv4(None, None, &addrs),
        Some(Ipv4Addr::new(192, 168, 1, 192))
    );
    // Default route on en0 is trusted directly.
    assert_eq!(
        pick_lan_ipv4(Some(Ipv4Addr::new(192, 168, 1, 192)), Some("en0"), &addrs),
        Some(Ipv4Addr::new(192, 168, 1, 192))
    );
    // Tailscale exit node owns the default route → fall back to en0 from the
    // interface table, never the 100.64/10 address.
    assert_eq!(
        pick_lan_ipv4(Some(Ipv4Addr::new(100, 100, 1, 2)), Some("utun4"), &addrs),
        Some(Ipv4Addr::new(192, 168, 1, 192))
    );
    // A private-IP VPN tunnel on the default route is still excluded.
    assert_eq!(
        pick_lan_ipv4(Some(Ipv4Addr::new(10, 8, 0, 3)), Some("utun2"), &addrs),
        Some(Ipv4Addr::new(192, 168, 1, 192))
    );
    // Unknown physical default-route interfaces (e.g. a Linux bond/bridge) are
    // trusted when the OS itself routes through them.
    let mut with_bond = addrs.clone();
    with_bond.push(iface("bond0", "10.20.0.2", true));
    assert_eq!(
        pick_lan_ipv4(Some(Ipv4Addr::new(10, 20, 0, 2)), Some("bond0"), &with_bond),
        Some(Ipv4Addr::new(10, 20, 0, 2))
    );

    // Only virtual / link-local / public / inactive addresses → no LAN URL.
    let unusable = vec![
        iface("utun3", "100.64.0.9", true),
        iface("awdl0", "169.254.1.2", true),
        iface("bridge0", "192.168.64.1", true),
        iface("en0", "8.8.8.8", true),
        iface("en1", "10.9.9.9", false),
        iface("lo0", "127.0.0.1", true),
    ];
    assert_eq!(pick_lan_ipv4(None, None, &unusable), None);
    assert_eq!(
        pick_lan_ipv4(Some(Ipv4Addr::new(100, 64, 0, 9)), Some("utun3"), &unusable),
        None
    );
    assert_eq!(pick_lan_ipv4(None, None, &[]), None);
}

#[test]
fn parse_route_default_interface_reads_macos_route_output() {
    let sample = "   route to: default
destination: default
       mask: default
    gateway: 192.168.1.1
  interface: en0
      flags: <UP,GATEWAY,DONE,STATIC,PRCLONING,GLOBAL>
";
    assert_eq!(
        parse_route_default_interface(sample).as_deref(),
        Some("en0")
    );
    assert_eq!(
        parse_route_default_interface("route: writing to routing socket: not in table"),
        None
    );
}

#[test]
fn parse_ip_addr_and_proc_net_route_are_linux_fixtures() {
    let ip_out = "1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: docker0    inet 172.17.0.1/16 brd 172.17.255.255 scope global docker0\\       valid_lft forever preferred_lft forever
3: wlp2s0    inet 192.168.50.10/24 brd 192.168.50.255 scope global dynamic wlp2s0\\       valid_lft 86000sec preferred_lft 86000sec
";
    let addrs = parse_ip_addr(ip_out);
    assert_eq!(addrs.len(), 3);
    assert!(addrs
        .iter()
        .any(|a| a.name == "wlp2s0" && a.ip == Ipv4Addr::new(192, 168, 50, 10)));
    assert!(addrs.iter().all(|a| a.active));

    let route =
        "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
eth0\t00000000\t0101A8C0\t0003\t0\t0\t0\t00000000\t0\t0\t0
";
    assert_eq!(parse_proc_net_route(route).as_deref(), Some("eth0"));
    assert_eq!(
        parse_proc_net_route("Iface\tDestination\tGateway\n").as_deref(),
        None
    );

    // Default route on wlp2s0 → wireless wins over the docker bridge.
    assert_eq!(
        pick_lan_ipv4(Some(Ipv4Addr::new(200, 1, 1, 1)), Some("wlp2s0"), &addrs),
        Some(Ipv4Addr::new(192, 168, 50, 10))
    );
    // No default route info → physical wireless wins over docker0.
    assert_eq!(
        pick_lan_ipv4(None, None, &addrs),
        Some(Ipv4Addr::new(192, 168, 50, 10))
    );
}

#[tokio::test]
async fn detect_lan_ipv4_reports_a_private_physical_address_when_online() {
    let addrs = system_interface_addrs().await;
    let (default_ip, default_iface) = default_route_probe().await;
    let detected = detect_lan_ipv4().await;
    eprintln!(
        "detected LAN IPv4: {detected:?} (default_ip={default_ip:?}, default_iface={default_iface:?}, interface_count={})",
        addrs.len()
    );
    if let Some(ip) = detected {
        assert!(is_usable_lan_ipv4(ip), "{ip} must be RFC 1918");
        if let Some(name) = default_iface.as_deref() {
            if !is_excluded_interface(name) {
                assert_eq!(default_ip, Some(ip), "default route address must win");
            }
        }
        // A LAN address must come from an active, non-virtual interface.
        assert!(
            addrs
                .iter()
                .any(|a| a.ip == ip && a.active && !is_excluded_interface(&a.name)),
            "detected {ip} must belong to an active physical interface: {addrs:?}"
        );
    }
}

#[tokio::test]
async fn lan_self_check_reports_reachable_through_real_health_and_unreachable_when_closed() {
    let backend = MockBackend::new();
    let auth = Arc::new(RemoteAuth::new());
    let router = build_router(Arc::new(RemoteContext::new(backend, auth, 0)));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind ephemeral");
    let port = listener.local_addr().expect("addr").port();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let task = spawn_http_server(listener, router, shutdown_rx);
    assert!(
        probe_lan_health("127.0.0.1", port, Duration::from_secs(2)).await,
        "own /api/health through the listener must report reachable"
    );
    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    // Closed port → unreachable, bounded by the short timeout.
    let started = std::time::Instant::now();
    assert!(!probe_lan_health("127.0.0.1", port, Duration::from_millis(300)).await);
    assert!(started.elapsed() < Duration::from_secs(2));
    // Invalid host → false, never a panic.
    assert!(!probe_lan_health("not-an-ip", port, Duration::from_millis(200)).await);
}

#[tokio::test]
async fn bind_remote_listeners_binds_wildcard_ipv4_and_optional_ipv6() {
    let listeners = bind_remote_listeners(0).await.expect("bind ephemeral");
    let v4 = listeners.ipv4.local_addr().expect("v4 addr");
    assert!(v4.ip().is_unspecified(), "IPv4 listener must bind 0.0.0.0");
    assert!(v4.is_ipv4());
    assert!(v4.port() > 0);
    assert_eq!(listeners.port, v4.port());
    if let Some(ipv6) = &listeners.ipv6 {
        let v6 = ipv6.local_addr().expect("v6 addr");
        assert!(v6.ip().is_unspecified(), "IPv6 listener must bind [::]");
        assert!(v6.is_ipv6());
        assert_eq!(v6.port(), v4.port());
        // The optional IPv6 socket really accepts local IPv6 clients.
        assert!(tokio::net::TcpStream::connect(("::1", v4.port()))
            .await
            .is_ok());
    }
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", v4.port()))
            .await
            .is_ok(),
        "IPv4 loopback must reach the wildcard listener"
    );
}
// ---------------------------------------------------------------------------
// Tailscale parsing + command construction via injected runner
// ---------------------------------------------------------------------------

struct ScriptedTailscale {
    available: AtomicBool,
    connected: AtomicBool,
    serve_enabled: AtomicBool,
    target: Mutex<String>,
    serve_report: Mutex<Option<String>>,
    failed_probe: AtomicBool,
    fail_enable: Mutex<Option<String>>,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl ScriptedTailscale {
    fn connected() -> Arc<Self> {
        Arc::new(Self {
            available: AtomicBool::new(true),
            connected: AtomicBool::new(true),
            serve_enabled: AtomicBool::new(false),
            target: Mutex::new(String::new()),
            serve_report: Mutex::new(None),
            failed_probe: AtomicBool::new(false),
            fail_enable: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self) -> Vec<(String, Vec<String>)> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn fail_enable(&self, message: &str) {
        *self.fail_enable.lock().unwrap_or_else(|e| e.into_inner()) = Some(message.to_owned());
    }
}

#[async_trait::async_trait]
impl CommandRunner for ScriptedTailscale {
    async fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).push((
            program.to_owned(),
            args.iter().map(|arg| (*arg).to_owned()).collect(),
        ));
        if program != "tailscale" {
            return Err(format!("unexpected program {program}"));
        }
        if !self.available.load(Ordering::SeqCst) {
            return Ok(CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: "command not found".to_owned(),
            });
        }
        match args {
            ["version"] => Ok(CommandOutput {
                success: true,
                stdout: "1.80.0\n".to_owned(),
                stderr: String::new(),
            }),
            ["status", "--json"] => {
                let state = if self.connected.load(Ordering::SeqCst) {
                    "Running"
                } else {
                    "NeedsLogin"
                };
                Ok(CommandOutput {
                    success: true,
                    stdout: json!({
                        "BackendState": state,
                        "Self": {
                            "DNSName": "truongbook.tail1234.ts.net.",
                            "TailscaleIPs": ["100.64.0.9", "fd7a:115c:a1e0::9"]
                        }
                    })
                    .to_string(),
                    stderr: String::new(),
                })
            }
            ["serve", "status", "--json"] => {
                let body = if let Some(report) = self.serve_report.lock().unwrap().clone() {
                    report
                } else if self.serve_enabled.load(Ordering::SeqCst) {
                    serving(&self.target.lock().unwrap()).to_string()
                } else {
                    "{}".to_owned()
                };
                Ok(CommandOutput {
                    success: !self.failed_probe.load(Ordering::SeqCst),
                    stdout: body,
                    stderr: String::new(),
                })
            }
            ["serve", "--bg", "--https=443", target] => {
                if let Some(message) = self
                    .fail_enable
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                {
                    return Ok(CommandOutput {
                        success: false,
                        stdout: String::new(),
                        stderr: message,
                    });
                }
                if !target.starts_with("http://127.0.0.1:") {
                    return Ok(CommandOutput {
                        success: false,
                        stdout: String::new(),
                        stderr: "bad target".to_owned(),
                    });
                }
                *self.target.lock().unwrap() = (*target).to_owned();
                self.serve_enabled.store(true, Ordering::SeqCst);
                Ok(CommandOutput {
                    success: true,
                    stdout: "Available within your tailnet".to_owned(),
                    stderr: String::new(),
                })
            }
            ["serve", "--https=443", "off"] => {
                self.serve_enabled.store(false, Ordering::SeqCst);
                Ok(CommandOutput {
                    success: true,
                    stdout: "ok".to_owned(),
                    stderr: String::new(),
                })
            }
            other => Ok(CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: format!("unexpected args {other:?}"),
            }),
        }
    }
}

#[tokio::test]
async fn tailscale_probe_parses_status_and_unavailable_guidance() {
    let runner = ScriptedTailscale::connected();
    let status = probe_tailscale(runner.as_ref(), 38421).await;
    assert!(status.available && status.connected);
    assert_eq!(status.machine_name.as_deref(), Some("truongbook"));
    assert_eq!(
        status.tailnet_url.as_deref(),
        Some("https://truongbook.tail1234.ts.net")
    );
    assert_eq!(status.tailscale_ip.as_deref(), Some("100.64.0.9"));
    assert!(!status.serve_enabled);
    assert!(status.error.is_none() && status.guidance.is_none());

    // Unavailable CLI → actionable guidance, no panic.
    let missing = ScriptedTailscale::connected();
    missing.available.store(false, Ordering::SeqCst);
    let status = probe_tailscale(missing.as_ref(), 38421).await;
    assert!(!status.available && !status.connected);
    assert!(status
        .guidance
        .unwrap_or_default()
        .contains("Install Tailscale"));
    assert!(status.error.unwrap_or_default().contains("not available"));

    // Installed but not connected → short guidance to sign in.
    let offline = ScriptedTailscale::connected();
    offline.connected.store(false, Ordering::SeqCst);
    let status = probe_tailscale(offline.as_ref(), 38421).await;
    assert!(status.available && !status.connected);
    assert_eq!(
        status.guidance.as_deref(),
        Some("Open Tailscale and sign in, then refresh.")
    );
    assert_eq!(status.error.as_deref(), Some("Tailscale is not connected."));
}

#[tokio::test]
async fn tailscale_enable_disable_use_fixed_args_and_report_actionable_failure() {
    let runner = ScriptedTailscale::connected();
    let enabled = tailscale_enable(runner.as_ref(), 38421)
        .await
        .expect("serve enabled");
    assert!(enabled.serve_enabled);
    assert_eq!(
        enabled.tailnet_url.as_deref(),
        Some("https://truongbook.tail1234.ts.net")
    );
    let calls = runner.calls();
    let enable_call = calls
        .iter()
        .find(|(_, args)| {
            args.first().map(String::as_str) == Some("serve") && args.contains(&"--bg".to_owned())
        })
        .expect("enable call recorded");
    assert_eq!(enable_call.0, "tailscale");
    assert_eq!(
        enable_call.1,
        vec!["serve", "--bg", "--https=443", "http://127.0.0.1:38421"]
    );
    // No shell interpolation: "off" is a fixed arg value, never user input.
    let disabled = tailscale_disable(
        runner.as_ref(),
        38421,
        enabled.tailnet_url.as_deref().unwrap(),
    )
    .await
    .expect("serve disabled");
    assert!(!disabled.serve_enabled);
    let calls = runner.calls();
    let disable_call = calls
        .iter()
        .rfind(|(_, args)| args.last().map(String::as_str) == Some("off"))
        .expect("disable call recorded");
    assert_eq!(disable_call.1, vec!["serve", "--https=443", "off"]);

    // Failure surfaces a short, bounded stderr detail (no prose/commands).
    let failing = ScriptedTailscale::connected();
    failing.fail_enable("access denied: not an operator");
    let error = tailscale_enable(failing.as_ref(), 38421)
        .await
        .expect_err("enable should fail");
    assert!(error.contains("access denied: not an operator"));
    assert!(error.starts_with("Could not enable Tailscale HTTPS:"));
    assert!(error.len() < 200, "error stays short: {error}");
    assert!(!failing.serve_enabled.load(Ordering::SeqCst));
}

// ---------------------------------------------------------------------------
// RemoteControl lifecycle over a real loopback listener (mock backend/runner)
// ---------------------------------------------------------------------------

async fn start_ephemeral(control: &RemoteControl) -> (u16, RemoteStatus) {
    let listeners = bind_remote_listeners(0).await.expect("bind ephemeral");
    let port = listeners.ipv4.local_addr().expect("addr").port();
    let status = control
        .start_with(Some(port), |requested| async move {
            assert_eq!(requested, port);
            Ok(listeners)
        })
        .await
        .expect("ephemeral server starts");
    assert_eq!(status.port, port);
    (port, status)
}

#[tokio::test]
async fn concurrent_servers_keep_their_bound_ports_through_start_and_stop() {
    let server =
        || RemoteControl::with_parts(MockBackend::new(), ScriptedTailscale::connected(), false);
    let (a, b) = (server(), server());
    let ((first, left), (second, right)) = tokio::join!(start_ephemeral(&a), start_ephemeral(&b));
    assert_ne!(first, second);
    assert!(left.running && right.running);
    assert_eq!(a.start(Some(second)).await.unwrap().port, first);
    assert!(!a.stop().await.running);
    assert!(b.status().await.running);
    let socket = tokio::net::TcpStream::connect(("127.0.0.1", second))
        .await
        .unwrap();
    assert_eq!(socket.peer_addr().unwrap().port(), second);
    drop(socket);
    assert!(!b.stop().await.running);
}

#[tokio::test]
async fn lifecycle_start_serves_real_http_then_stop_closes_and_revokes() {
    let backend = MockBackend::new();
    let runner = ScriptedTailscale::connected();
    let control = RemoteControl::with_parts(backend.clone(), runner.clone(), false);
    // Default off; status has no PIN/QR and loopback URL only.
    let status = control.status().await;
    assert!(!status.running);
    assert!(status.pairing_code.is_none() && status.qr_svg.is_none());
    assert!(status.urls.preferred_pairing_url.is_none());
    assert_eq!(
        status.urls.loopback,
        format!("http://127.0.0.1:{DEFAULT_PORT}")
    );
    // Regenerate requires a running server.
    assert!(control.regenerate_pin().await.is_err());

    let (port, started) = start_ephemeral(&control).await;
    assert!(started.running);
    assert_eq!(started.port, port);
    let pin = started.pairing_code.clone().expect("pairing code");
    assert_eq!(pin.len(), 6);
    let qr = started.qr_svg.clone().expect("QR svg");
    assert!(qr.contains("<svg"));
    let preferred = started
        .urls
        .preferred_pairing_url
        .clone()
        .expect("preferred URL");
    assert!(preferred.contains("#pair=") && preferred.ends_with(&pin));
    // T26: the QR is built from that exact preferred URL, and the LAN URL is
    // preferred over `.local`/direct Tailscale whenever a LAN IPv4 exists.
    assert_eq!(
        started.qr_svg.as_deref(),
        make_qr_svg(preferred.as_str()).as_deref(),
        "QR payload must equal the preferred pairing URL"
    );
    if let Some(lan) = started.urls.lan.as_deref() {
        assert_eq!(
            preferred,
            format!("{lan}/#pair={pin}"),
            "LAN URL must be the default pairing target"
        );
        assert!(
            !preferred.contains("truongcode.local"),
            "`.local` must not be the pairing target while LAN exists"
        );
        assert_eq!(started.lan.url.as_deref(), Some(lan));
        assert!(
            matches!(
                started.lan.state,
                RemoteLanState::Reachable | RemoteLanState::Unreachable
            ),
            "a detected LAN URL must carry a self-check result"
        );
    } else {
        assert_eq!(started.lan.state, RemoteLanState::Unavailable);
        assert!(started.lan.url.is_none());
    }
    assert_eq!(started.urls.loopback, format!("http://127.0.0.1:{port}"));
    assert_eq!(
        started.mdns.url.as_deref(),
        Some(format!("http://truongcode.local:{port}").as_str())
    );
    assert_eq!(started.paired_clients, 0);

    // The TCP listener really serves the public surface + auth-protected API.
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}");
    let health: Value = client
        .get(format!("{base}/api/health"))
        .send()
        .await
        .expect("health")
        .json()
        .await
        .expect("json");
    assert_eq!(health["ok"], json!(true));
    let unauth = client
        .get(format!("{base}/api/state"))
        .send()
        .await
        .expect("state");
    assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);
    let login = client
        .post(format!("{base}/api/auth"))
        .header("content-type", "application/json")
        .body(json!({"pin": pin}).to_string())
        .send()
        .await
        .expect("login");
    assert_eq!(login.status(), reqwest::StatusCode::OK);
    let cookie = login
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").to_owned())
        .expect("cookie");
    let state = client
        .get(format!("{base}/api/state"))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("authed state");
    assert_eq!(state.status(), reqwest::StatusCode::OK);
    let state_body: Value = state.json().await.expect("state json");
    assert_eq!(
        state_body["snapshot"]["workspace_path"],
        json!("/work/current")
    );

    // Regenerating the PIN revokes the old session and changes the code.
    let regenerated = control.regenerate_pin().await.expect("regenerate");
    let new_pin = regenerated.pairing_code.clone().expect("new pin");
    assert_ne!(new_pin, pin);
    assert_eq!(regenerated.paired_clients, 0);
    let stale = client
        .get(format!("{base}/api/state"))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("stale state");
    assert_eq!(stale.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Stop: server socket closes and status returns to off (no PIN/QR).
    let stopped = control.stop().await;
    assert!(!stopped.running);
    assert!(stopped.pairing_code.is_none() && stopped.qr_svg.is_none());
    assert_eq!(stopped.paired_clients, 0);
    let after = client.get(format!("{base}/api/health")).send().await;
    assert!(after.is_err(), "listener is closed after stop");
    // Idempotent stop.
    assert!(!control.stop().await.running);
}

#[tokio::test]
async fn lifecycle_rejects_bad_ports_and_port_in_use_cleanly() {
    let control =
        RemoteControl::with_parts(MockBackend::new(), ScriptedTailscale::connected(), false);
    for port in [0u16, 80, 1023, 65535] {
        if port == 65535 {
            continue;
        }
        let error = control
            .start(Some(port))
            .await
            .expect_err("privileged port rejected");
        assert!(error.contains("1024 and 65535"), "{error}");
    }
    let holder = std::net::TcpListener::bind("0.0.0.0:0").expect("hold port");
    let busy_port = holder.local_addr().expect("addr").port();
    let error = control
        .start(Some(busy_port))
        .await
        .expect_err("busy port rejected");
    assert!(error.contains("Could not bind port"));
    assert!(!control.status().await.running);
    assert!(control.status().await.last_error.is_some());
    drop(holder);
}

#[tokio::test]
async fn lifecycle_tailscale_enable_disable_and_stop_cleanup() {
    let backend = MockBackend::new();
    let runner = ScriptedTailscale::connected();
    let control = RemoteControl::with_parts(backend, runner.clone(), false);
    let (port, started) = start_ephemeral(&control).await;
    assert!(!started.tailscale.serve_enabled);
    // Must be running before enabling Tailscale.
    let enabled = control.enable_tailscale().await.expect("enable");
    assert_eq!(enabled.port, port);
    assert!(enabled.tailscale.serve_enabled);
    assert_eq!(
        enabled.urls.tailscale.as_deref(),
        Some("https://truongbook.tail1234.ts.net")
    );
    let preferred = enabled
        .urls
        .preferred_pairing_url
        .clone()
        .expect("preferred");
    assert!(preferred.starts_with("https://truongbook.tail1234.ts.net/#pair="));
    let pin = enabled.pairing_code.clone().expect("pin");
    assert!(preferred.ends_with(&pin));
    // Enabling without a running server is refused cleanly.
    let stopped_once = control.stop().await;
    assert!(!stopped_once.running);
    assert!(control.enable_tailscale().await.is_err());
    // The stop above ran `tailscale serve --https=443 off` because we enabled it.
    let disable_calls = runner
        .calls()
        .into_iter()
        .filter(|(_, args)| {
            args == &vec![
                "serve".to_owned(),
                "--https=443".to_owned(),
                "off".to_owned(),
            ]
        })
        .count();
    assert!(
        disable_calls >= 1,
        "stop disables Serve when this server enabled it"
    );

    // Restart and verify disable button path.
    let (_, restarted) = start_ephemeral(&control).await;
    assert!(restarted.running);
    let enabled = control.enable_tailscale().await.expect("enable again");
    assert!(enabled.tailscale.serve_enabled);
    let disabled = control.disable_tailscale().await.expect("disable");
    assert!(!disabled.tailscale.serve_enabled);
    assert!(disabled.urls.tailscale.is_none());
    control.stop().await;
}

#[tokio::test]
async fn tailscale_failure_during_enable_is_returned_and_keeps_server_running() {
    let runner = ScriptedTailscale::connected();
    runner.fail_enable("not an operator");
    let control = RemoteControl::with_parts(MockBackend::new(), runner, false);
    let (_, started) = start_ephemeral(&control).await;
    assert!(started.running);
    let error = control
        .enable_tailscale()
        .await
        .expect_err("serve failure surfaces");
    assert!(error.contains("not an operator"));
    let status = control.status().await;
    assert!(status.running, "HTTP server stays up when Tailscale fails");
    assert!(!status.tailscale.serve_enabled);
    assert!(status
        .last_error
        .unwrap_or_default()
        .contains("not an operator"));
    control.stop().await;
}

/// Non-loopback end-to-end check: bind the real remote server on all
/// interfaces and request `/api/health` through the detected LAN IPv4 (the
/// address the QR now encodes), then assert the self-check agrees. Skipped
/// gracefully on machines with no LAN IPv4 at all.
#[tokio::test]
async fn non_loopback_listener_answers_health_and_self_check_over_detected_lan_ipv4() {
    let Some(ip) = detect_lan_ipv4().await else {
        eprintln!("skipping non-loopback bind test: no LAN IPv4 on this machine");
        return;
    };
    let control =
        RemoteControl::with_parts(MockBackend::new(), ScriptedTailscale::connected(), false);
    let (_, started) = start_ephemeral(&control).await;
    let expected_lan = format!("http://{ip}:{}", started.port);
    assert_eq!(started.urls.lan.as_deref(), Some(expected_lan.as_str()));
    assert_eq!(started.lan.url.as_deref(), Some(expected_lan.as_str()));
    assert_eq!(
        started.lan.state,
        RemoteLanState::Reachable,
        "own LAN /api/health self-check must succeed against the listener"
    );
    let pin = started.pairing_code.clone().expect("pin");
    assert_eq!(
        started.urls.preferred_pairing_url.as_deref(),
        Some(format!("{expected_lan}/#pair={pin}").as_str())
    );

    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("client");
    let health: Value = client
        .get(format!("{expected_lan}/api/health"))
        .send()
        .await
        .expect("LAN health request")
        .json()
        .await
        .expect("health json");
    assert_eq!(health["ok"], json!(true));
    assert_eq!(health["app"], json!("truongcode"));

    // The companion web app + auth also work through the LAN address, not just
    // loopback (the actual phone path).
    let index = client
        .get(format!("{expected_lan}/"))
        .send()
        .await
        .expect("LAN index");
    assert_eq!(index.status(), reqwest::StatusCode::OK);
    let login = client
        .post(format!("{expected_lan}/api/auth"))
        .header("content-type", "application/json")
        .body(json!({"pin": pin}).to_string())
        .send()
        .await
        .expect("LAN login");
    assert_eq!(login.status(), reqwest::StatusCode::OK);
    control.stop().await;
}

#[tokio::test]
async fn model_endpoint_pins_the_displayed_primary_and_accepts_only_offered_effort() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let id = Uuid::new_v4();
    let target = json!({"workspace":"/work/current","session_id":id,"agent":"critic","model":"m1"});
    {
        let mut state = app.backend.state.lock().unwrap();
        state.snapshot["session"] = json!({"id":id,"parent_id":null});
        state.snapshot["agent"] = json!("critic");
        state.snapshot["models"][0]["reasoning_variants"] =
            json!([{"id":"default"},{"id":"minimal"}]);
        state.snapshot["models"][1]["reasoning_variants"] = json!([{"id":"default"}]);
    }
    for (key, value) in [
        ("session_id", Value::Null),
        ("session_id", json!(Uuid::new_v4())),
        ("model", json!("m2")),
        ("workspace", json!("/other")),
        ("agent", json!("build")),
    ] {
        let mut stale = target.clone();
        stale[key] = value;
        let (status, _) = post(
            &app.router,
            "/api/model",
            &token,
            json!({"modelId":"m2","target":stale}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    for model in ["m1", "m2"] {
        let (status, _) = post(
            &app.router,
            "/api/model",
            &token,
            json!({"modelId":model,"reasoningEffort":"max","target":target}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert!(app.backend.calls().is_empty());
    let (status, response) = post(
        &app.router,
        "/api/model",
        &token,
        json!({"modelId":"m1","reasoningEffort":"minimal","target":target}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["snapshot"]["agent"], "critic");
    assert_eq!(
        app.backend.calls(),
        vec![("set_reasoning_effort".to_owned(), json!("minimal"))]
    );
    app.backend.state.lock().unwrap().snapshot["busy"] = json!(true);
    let (status, _) = post(
        &app.router,
        "/api/model",
        &token,
        json!({"modelId":"m2","target":target}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(app.backend.call_names(), vec!["set_reasoning_effort"]);
}

#[tokio::test]
async fn paired_prompts_require_a_complete_current_target_or_capture_legacy_ownership() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let owner = json!({"workspace":"/work/current","agent":"build","model":"m1","session_id":null});
    for invalid in [
        json!({"prompt":"bad","target":null}),
        json!({"prompt":"bad","mode":"build"}),
        json!({"prompt":"bad","target":owner}),
        json!({"prompt":"bad","target":owner,"mode":null}),
        json!({"prompt":"bad","target":{"workspace":"/work/current","agent":"build","model":"m1"},"mode":"build"}),
        json!({"prompt":"bad","target":{"workspace":"/work/current","agent":"build","model":"m1","session_id":"bad-id"},"mode":"build"}),
    ] {
        let (status, _) = post(&app.router, "/api/prompt", &token, invalid).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    for (key, value) in [
        ("workspace", json!("/work/changed")),
        ("agent", json!("other")),
        ("model", json!("m2")),
        ("session_id", json!(Uuid::new_v4())),
    ] {
        let mut stale = owner.clone();
        stale[key] = value;
        let (status, response) = post(
            &app.router,
            "/api/prompt",
            &token,
            json!({"prompt":"not sent","target":stale,"mode":"build"}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{response}");
    }
    let (status, _) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt":"not sent","target":owner,"mode":"plan"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(app.backend.calls().is_empty());
    let (status, response) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt":"first","target":owner,"mode":"build"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let id = &response["snapshot"]["session"]["id"];
    assert!(id.is_string());
    assert_eq!(
        response["promptResult"],
        json!({"session_id":id,"created_workspace":"/work/current","created_session_at":1234})
    );
    app.backend.state.lock().unwrap().snapshot["busy"] = json!(false);
    let (status, stale) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt":"wrong session","target":owner,"mode":"build"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");
    let (status, legacy) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt":"legacy"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(legacy["promptResult"], json!({"session_id":id}));
    assert_eq!(app.backend.call_names(), vec!["send_prompt", "send_prompt"]);
}

#[tokio::test]
async fn paired_controls_reject_partial_targets_pending_turns_and_workers() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let chat = json!({"workspace":"/work/current","agent":"build","model":"m1","session_id":null});
    for invalid in [
        Value::Null,
        json!({}),
        json!({"chat":chat,"mode":"build"}),
        json!({"chat":chat,"turn":null}),
        json!({"chat":chat,"mode":"plan","turn":"bad-id"}),
        json!({"chat":{"workspace":"/work/current","agent":"build","model":"m1"},"mode":"build","turn":null}),
    ] {
        for (path, body) in [
            ("/api/cancel", json!({"target":invalid})),
            ("/api/mode", json!({"target":invalid,"mode":"plan"})),
        ] {
            let (status, _) = post(&app.router, path, &token, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }
    for (path, body) in [
        ("/api/mode", json!(["plan"])),
        ("/api/cancel", json!([])),
        ("/api/cancel", json!({"turn":"missing-chat"})),
        (
            "/api/mode",
            json!({"mode":"plan","workspace":"/work/current"}),
        ),
    ] {
        let (status, _) = post(&app.router, path, &token, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = post(&app.router, "/api/cancel", &token, json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    for worker in [false, true] {
        {
            let mut state = app.backend.state.lock().unwrap();
            state.snapshot["busy"] = json!(true);
            if worker {
                state.snapshot["session"] = json!({"id":Uuid::new_v4(),"parent_id":Uuid::new_v4()});
                state.snapshot["active_turn_id"] = json!(Uuid::new_v4());
            }
        }
        for (path, body) in [
            ("/api/mode", json!({"mode":"plan"})),
            ("/api/cancel", json!({})),
        ] {
            let (status, _) = post(&app.router, path, &token, body).await;
            assert_eq!(status, StatusCode::CONFLICT);
        }
    }
    assert!(app.backend.calls().is_empty());
}

#[tokio::test]
async fn paired_controls_bind_the_mode_and_turn_even_when_the_session_is_reused() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let (status, data) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt":"start"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let session = &data["snapshot"]["session"]["id"];
    let turn = &data["snapshot"]["active_turn_id"];
    assert_ne!(session, turn);
    assert!(turn.is_string());
    let chat =
        json!({"workspace":"/work/current","agent":"build","model":"m1","session_id":session});
    let before = json!({"chat":chat,"mode":"build","turn":turn});
    let (status, data) = post(
        &app.router,
        "/api/mode",
        &token,
        json!({"mode":"plan","target":before}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["snapshot"]["mode"], "plan");
    assert_eq!(data["snapshot"]["active_turn_id"], *turn);
    let (status, _) = post(&app.router, "/api/cancel", &token, json!({"target":before})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let after = json!({"chat":chat,"mode":"plan","turn":turn});
    let (status, _) = post(
        &app.router,
        "/api/mode",
        &token,
        json!({"mode":"build","target":after}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, data) = post(&app.router, "/api/cancel", &token, json!({"target":after})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["snapshot"]["busy"], false);
    let (status, data) = post(
        &app.router,
        "/api/prompt",
        &token,
        json!({"prompt":"again"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["snapshot"]["session"]["id"], *session);
    assert_ne!(data["snapshot"]["active_turn_id"], *turn);
    let (status, _) = post(&app.router, "/api/cancel", &token, json!({"target":after})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, data) = post(&app.router, "/api/cancel", &token, json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["snapshot"]["busy"], false);
    let idle = json!({"chat":chat,"mode":"plan","turn":null});
    let (status, data) = post(
        &app.router,
        "/api/mode",
        &token,
        json!({"mode":"build","target":idle}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["snapshot"]["mode"], "build");
    assert_eq!(
        app.backend.call_names(),
        vec![
            "send_prompt",
            "switch_mode",
            "cancel_turn",
            "send_prompt",
            "cancel_turn",
            "switch_mode"
        ]
    );
}

#[tokio::test]
async fn paired_new_and_rename_validate_the_reviewed_owner_and_title_on_the_wire() {
    let app = test_app();
    let (token, _) = login(&app).await;
    let chat = json!({"workspace":"/work/current","model":"m1","agent":"build","session_id":null});
    let target = json!({"chat":chat,"mode":"build","turn":null});
    let new = "/api/session/new";
    let rename = "/api/session/rename";
    for (path, invalid) in [
        (new, json!({"target":null})),
        (new, json!({"workspace":"other"})),
        (rename, json!({"title":"late","target":null})),
        (
            rename,
            json!({"title":"late","target":{"session_id":Uuid::new_v4(),"workspace":"/work/current"}}),
        ),
        (
            rename,
            json!({"title":"late","target":{"session_id":Uuid::new_v4(),"workspace":"/work/current","title":"","extra":true}}),
        ),
        (rename, json!({"title":"late","session_id":Uuid::new_v4()})),
    ] {
        let (status, _) = post(&app.router, path, &token, invalid).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert!(app.backend.calls().is_empty());
    let (status, data) = post(&app.router, new, &token, json!({"target":target})).await;
    assert_eq!(status, StatusCode::OK);
    let id = &data["createdSessionId"];
    assert!(id.is_string());
    assert_eq!(data["snapshot"]["session"]["id"], *id);
    let (status, _) = post(&app.router, new, &token, json!({"target":target})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let old = json!({"session_id":id,"workspace":"/work/current","title":""});
    let (status, data) = post(
        &app.router,
        rename,
        &token,
        json!({"title":" Title ","target":old}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["snapshot"]["session"]["title"], "Title");
    for stale in [
        old,
        json!({"session_id":id,"workspace":"/work/other","title":"Title"}),
        json!({"session_id":Uuid::new_v4(),"workspace":"/work/current","title":"Title"}),
    ] {
        let (status, error) = post(
            &app.router,
            rename,
            &token,
            json!({"title":"must not apply","target":stale}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(!error.to_string().contains("must not apply"));
    }
    let (status, data) = post(&app.router, rename, &token, json!({"title":"Legacy"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["snapshot"]["session"]["title"], "Legacy");
    assert_eq!(
        app.backend.calls(),
        vec![
            ("new_session".to_owned(), json!({})),
            ("rename_session".to_owned(), json!("Title")),
            ("rename_session".to_owned(), json!("Legacy")),
        ]
    );
}

#[tokio::test]
async fn exit_does_not_probe_a_remote_service_that_was_never_started_or_allow_restart() {
    let runner = ScriptedTailscale::connected();
    let control = RemoteControl::with_parts(MockBackend::new(), runner.clone(), false);
    control.shutdown().await;
    assert!(!control.status().await.running);
    assert!(!control.stop().await.running);
    assert!(control.start(None).await.is_err());
    assert!(control.disable_tailscale().await.is_err());
    control.shutdown().await;
    assert!(runner.calls().is_empty());
}

#[tokio::test(start_paused = true)]
async fn forced_http_shutdown_drops_the_listener_before_returning() {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let (started, ready) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        started.send(()).unwrap();
        std::future::pending::<()>().await;
        drop(listener);
    });
    ready.await.unwrap();
    let handle = task.abort_handle();
    finish_http_server(task).await;
    // No scheduling point between return and checking that the cancelled
    // future really finished and released the endpoint.
    assert!(handle.is_finished());
    let rebound = std::net::TcpListener::bind(address).unwrap();
    assert_eq!(rebound.local_addr().unwrap(), address);
}

#[tokio::test]
async fn exit_closes_listener_and_checks_only_managed_serve_ownership_before_removal() {
    for managed in [false, true] {
        let runner = ScriptedTailscale::connected();
        let control = RemoteControl::with_parts(MockBackend::new(), runner.clone(), false);
        let (port, _) = start_ephemeral(&control).await;
        if managed {
            control.enable_tailscale().await.unwrap();
        }
        let before = runner.calls().len();
        control.shutdown().await;
        control.shutdown().await;
        let calls = runner.calls();
        if managed {
            assert_eq!(
                &calls[before..],
                &[
                    (
                        "tailscale".to_owned(),
                        vec!["serve".to_owned(), "status".to_owned(), "--json".to_owned()]
                    ),
                    (
                        "tailscale".to_owned(),
                        vec![
                            "serve".to_owned(),
                            "--https=443".to_owned(),
                            "off".to_owned()
                        ]
                    )
                ]
            );
        } else {
            assert_eq!(calls.len(), before);
        }
        assert!(control.start(Some(port)).await.is_err());
        assert!(!control.status().await.running);
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err());
    }
}

fn serving(target: &str) -> Value {
    json!({"TCP":{"443":{"HTTPS":true}},"Web":{"truongbook.tail1234.ts.net:443":{"Handlers":{"/":{"Proxy":target}}}}})
}

#[tokio::test]
async fn tailscale_ignores_substrings_wrong_ports_extra_mounts_public_routes_and_failed_queries() {
    let runner = ScriptedTailscale::connected();
    let port = 38421;
    let exact = serving("http://127.0.0.1:38421");
    let mut shared = exact.clone();
    shared["Web"]["truongbook.tail1234.ts.net:443"]["Handlers"]["/docs"] =
        json!({"Path":"/private"});
    let mut public = exact.clone();
    public["AllowFunnel"] = json!({"truongbook.tail1234.ts.net:443":true});
    let mut foreground = exact.clone();
    foreground["Foreground"] = json!({"active":exact});
    let mut wrong_host = exact.clone();
    wrong_host["Web"] = json!({"other.ts.net:443":exact["Web"]["truongbook.tail1234.ts.net:443"]});
    for body in [
        "bad".into(),
        json!({"TCP":{"443":{"HTTPS":true}}}).to_string(),
        serving("http://127.0.0.1:384210").to_string(),
        serving("https://other:443/127.0.0.1:38421").to_string(),
        serving("http://127.0.0.1:38421/other").to_string(),
        json!({"unrelated":"https://127.0.0.1:38421/443"}).to_string(),
        shared.to_string(),
        public.to_string(),
        foreground.to_string(),
        wrong_host.to_string(),
    ] {
        *runner.serve_report.lock().unwrap() = Some(body.clone());
        let s = probe_tailscale(runner.as_ref(), port).await;
        assert!(!s.serve_enabled && !s.can_change_serve, "{body}");
        assert!(s.guidance.is_some());
        let urls = build_urls(port, None, false, &s, Some("123456"));
        assert!(urls.tailscale.is_none());
        assert!(!urls.preferred_pairing_url.unwrap().starts_with("https://"));
        assert!(tailscale_enable(runner.as_ref(), port).await.is_err());
    }
    runner.failed_probe.store(true, Ordering::SeqCst);
    *runner.serve_report.lock().unwrap() = Some(exact.to_string());
    let status = probe_tailscale(runner.as_ref(), port).await;
    assert!(!status.serve_enabled && !status.can_change_serve);
    assert!(tailscale_enable(runner.as_ref(), port).await.is_err());
    runner.failed_probe.store(false, Ordering::SeqCst);
    for body in ["null", "{}", r#"{"TCP":{"8080":{"HTTP":true}}}"#] {
        *runner.serve_report.lock().unwrap() = Some(body.to_owned());
        assert!(
            probe_tailscale(runner.as_ref(), port)
                .await
                .can_change_serve
        );
    }
    assert!(!runner
        .calls()
        .iter()
        .any(|(_, args)| args.iter().any(|arg| arg == "off" || arg == "--bg")));
}

#[tokio::test]
async fn remote_control_cannot_adopt_a_matching_existing_rule_or_remove_a_replacement() {
    for existing in [false, true] {
        let runner = ScriptedTailscale::connected();
        let control = RemoteControl::with_parts(MockBackend::new(), runner.clone(), false);
        let (port, started) = start_ephemeral(&control).await;
        assert!(started.tailscale.can_change_serve);
        assert!(control.disable_tailscale().await.is_err());
        if existing {
            *runner.serve_report.lock().unwrap() =
                Some(serving(&format!("http://127.0.0.1:{port}")).to_string());
            let status = control.refresh_tailscale().await;
            assert!(status.tailscale.serve_enabled);
            assert!(!status.tailscale.can_change_serve);
            assert!(control.enable_tailscale().await.is_err());
        } else {
            let status = control.enable_tailscale().await.unwrap();
            assert!(status.tailscale.can_change_serve && status.tailscale.serve_enabled);
            *runner.serve_report.lock().unwrap() = Some(serving("http://127.0.0.1:1").to_string());
            let changed = control.refresh_tailscale().await;
            assert!(!changed.tailscale.can_change_serve && !changed.tailscale.serve_enabled);
        }
        assert!(control.disable_tailscale().await.is_err());
        control.shutdown().await;
        let calls = runner.calls();
        assert!(!calls
            .iter()
            .any(|(_, args)| args.iter().any(|arg| arg == "off")));
        assert_eq!(
            calls
                .iter()
                .filter(|(_, args)| args.iter().any(|arg| arg == "--bg"))
                .count(),
            usize::from(!existing)
        );
    }
}

#[tokio::test]
async fn successful_cli_exit_does_not_imply_a_verified_private_serve_route() {
    let runner = ScriptedTailscale::connected();
    *runner.serve_report.lock().unwrap() = Some("{}".into());
    assert_eq!(
        tailscale_enable(runner.as_ref(), 38421).await.unwrap_err(),
        serve::UNVERIFIED
    );
    assert!(!probe_tailscale(runner.as_ref(), 38421).await.serve_enabled);
}

#[path = "remote_tests/question_privacy.rs"]
mod question_privacy;
