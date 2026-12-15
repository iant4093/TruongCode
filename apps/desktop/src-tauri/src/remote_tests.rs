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

// ---------------------------------------------------------------------------
// Mock runtime backend
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MockState {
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
    fn send_prompt<'a>(&'a self, prompt: String) -> BoxFut<'a, ()> {
        Box::pin(async move {
            if let Some(error) = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .busy_error
                .clone()
            {
                return Err(error);
            }
            self.record("send_prompt", json!(prompt));
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot["busy"] = json!(true);
            Ok(())
        })
    }
    fn cancel_turn<'a>(&'a self) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("cancel_turn", json!({}));
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot["busy"] = json!(false);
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
    fn new_session<'a>(&'a self) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("new_session", json!({}));
            Ok(())
        })
    }
    fn rename_session<'a>(&'a self, title: String) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("rename_session", json!(title));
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
    fn set_model<'a>(&'a self, model_id: String) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("set_model", json!(model_id));
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .snapshot["model_id"] = json!(model_id);
            Ok(())
        })
    }
    fn set_reasoning_effort<'a>(&'a self, effort: Option<String>) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("set_reasoning_effort", json!(effort));
            Ok(())
        })
    }
    fn switch_mode<'a>(&'a self, mode: AgentMode) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.record("switch_mode", json!(mode));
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

async fn raw_send(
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

fn csrf_headers(token: &str) -> Vec<(String, String)> {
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
fn urls_prefer_tailscale_then_mdns_then_lan_and_keep_loopback() {
    let mut ts = RemoteTailscaleStatus {
        available: true,
        connected: true,
        machine_name: Some("machine".to_owned()),
        tailnet_url: Some("https://machine.tailnet.ts.net".to_owned()),
        tailscale_ip: Some("100.64.0.9".to_owned()),
        serve_enabled: true,
        ..RemoteTailscaleStatus::default()
    };
    let urls = build_urls(38421, true, &ts, Some("123456"));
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
    // Without serve, mDNS (when active) wins over LAN.
    ts.serve_enabled = false;
    let urls = build_urls(38421, true, &ts, Some("654321"));
    assert_eq!(
        urls.preferred_pairing_url.as_deref(),
        Some("http://truongcode.local:38421/#pair=654321")
    );
    // mDNS inactive → loopback/LAN only.
    let urls = build_urls(38421, false, &ts, Some("654321"));
    assert!(!urls
        .preferred_pairing_url
        .as_deref()
        .unwrap_or("")
        .contains("truongcode.local"));
    let urls = build_urls(38421, true, &ts, None);
    assert!(urls.preferred_pairing_url.is_none());
}

// ---------------------------------------------------------------------------
// Tailscale parsing + command construction via injected runner
// ---------------------------------------------------------------------------

struct ScriptedTailscale {
    available: AtomicBool,
    connected: AtomicBool,
    serve_enabled: AtomicBool,
    fail_enable: Mutex<Option<String>>,
    calls: Mutex<Vec<(String, Vec<String>)>>,
}

impl ScriptedTailscale {
    fn connected() -> Arc<Self> {
        Arc::new(Self {
            available: AtomicBool::new(true),
            connected: AtomicBool::new(true),
            serve_enabled: AtomicBool::new(false),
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

impl CommandRunner for ScriptedTailscale {
    fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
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
                let body = if self.serve_enabled.load(Ordering::SeqCst) {
                    json!({"TCP":{"443":{"HTTPS":true}},"Web":{"truongbook.tail1234.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:38421"}}}}}).to_string()
                } else {
                    "{}".to_owned()
                };
                Ok(CommandOutput {
                    success: true,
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

#[test]
fn tailscale_probe_parses_status_and_unavailable_guidance() {
    let runner = ScriptedTailscale::connected();
    let status = probe_tailscale(runner.as_ref(), 38421);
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
    let status = probe_tailscale(missing.as_ref(), 38421);
    assert!(!status.available && !status.connected);
    assert!(status
        .guidance
        .unwrap_or_default()
        .contains("Install Tailscale"));
    assert!(status.error.unwrap_or_default().contains("not available"));

    // Installed but not connected → guidance to run tailscale up.
    let offline = ScriptedTailscale::connected();
    offline.connected.store(false, Ordering::SeqCst);
    let status = probe_tailscale(offline.as_ref(), 38421);
    assert!(status.available && !status.connected);
    assert!(status.guidance.unwrap_or_default().contains("tailscale up"));
    assert!(status.error.unwrap_or_default().contains("NeedsLogin"));
}

#[test]
fn tailscale_enable_disable_use_fixed_args_and_report_actionable_failure() {
    let runner = ScriptedTailscale::connected();
    let enabled = tailscale_enable(runner.as_ref(), 38421).expect("serve enabled");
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
    let disabled = tailscale_disable(runner.as_ref(), 38421).expect("serve disabled");
    assert!(!disabled.serve_enabled);
    let calls = runner.calls();
    let disable_call = calls
        .iter()
        .rfind(|(_, args)| args.last().map(String::as_str) == Some("off"))
        .expect("disable call recorded");
    assert_eq!(disable_call.1, vec!["serve", "--https=443", "off"]);

    // Failure surfaces stderr + admin/operator guidance.
    let failing = ScriptedTailscale::connected();
    failing.fail_enable("access denied: not an operator");
    let error = tailscale_enable(failing.as_ref(), 38421).expect_err("enable should fail");
    assert!(error.contains("access denied: not an operator"));
    assert!(error.contains("admin/operator"));
    assert!(!failing.serve_enabled.load(Ordering::SeqCst));
}

// ---------------------------------------------------------------------------
// RemoteControl lifecycle over a real loopback listener (mock backend/runner)
// ---------------------------------------------------------------------------

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
    listener.local_addr().expect("addr").port()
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

    let port = free_port();
    let started = control.start(Some(port)).await.expect("server starts");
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
    for port in [80u16, 1023, 65535] {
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
    let port = free_port();
    let started = control.start(Some(port)).await.expect("start");
    assert!(!started.tailscale.serve_enabled);
    // Must be running before enabling Tailscale.
    let enabled = control.enable_tailscale().await.expect("enable");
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
    let restarted = control.start(Some(free_port())).await.expect("restart");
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
    let started = control.start(Some(free_port())).await.expect("start");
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
