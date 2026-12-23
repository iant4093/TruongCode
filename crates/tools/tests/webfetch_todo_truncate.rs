//! Integration tests for `webfetch`, `todowrite` and the spillover truncation
//! helper. The web fetch tests use a local `tokio::net::TcpListener` HTTP
//! fixture server; no real network is ever touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::todo::{TodoItem, TodoStatus};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_core::{normalize_path, AgentEvent, AgentMode, EventBus};
use opencode_tools::todowrite::TodoWriteTool;
use opencode_tools::truncate::{
    truncate_tool_output, truncate_tool_output_to, TruncatedOutput, MAX_TOOL_OUTPUT_BYTES,
    MAX_TOOL_OUTPUT_LINES,
};
use opencode_tools::webfetch::WebfetchTool;
use serde_json::json;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Test doubles
// ---------------------------------------------------------------------------

#[derive(Default)]
struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}

    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }

    fn invalidate(&self, _path: &Path) {}

    fn clear(&self) {}
}

struct UnusedSnapshots;

#[async_trait]
impl SnapshotManager for UnusedSnapshots {
    async fn snapshot(
        &self,
        _session_id: Uuid,
        _message_id: Uuid,
        _paths: &[PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Err(SnapshotError::Other(
            "snapshot manager is not used by these tests".to_owned(),
        ))
    }

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Err(SnapshotError::Other(
            "snapshot manager is not used by these tests".to_owned(),
        ))
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Err(SnapshotError::Other(
            "snapshot manager is not used by these tests".to_owned(),
        ))
    }
}

#[derive(Clone)]
struct Permissions {
    decision: PermissionDecision,
    requests: Arc<Mutex<Vec<(PermissionAction, String)>>>,
}

impl Permissions {
    fn allowing() -> Arc<Self> {
        Self::with_decision(PermissionDecision::Allow)
    }

    fn denying() -> Arc<Self> {
        Self::with_decision(PermissionDecision::Deny)
    }

    fn with_decision(decision: PermissionDecision) -> Arc<Self> {
        Arc::new(Self {
            decision,
            requests: Arc::new(Mutex::new(Vec::new())),
        })
    }

    fn requests(&self) -> Vec<(PermissionAction, String)> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl PermissionRequester for Permissions {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        self.requests
            .lock()
            .unwrap()
            .push((request.action, request.target));
        Ok(self.decision)
    }
}

fn context(root: &Path, permissions: Arc<Permissions>, events: EventBus) -> ToolContext {
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "web-test-call".to_owned(),
        workspace_root: root.to_path_buf(),
        working_dir: root.to_path_buf(),
        agent_mode: AgentMode::Build,
        cancel: CancellationToken::new(),
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(UnusedSnapshots),
        lsp_client: None,
        permission_requester: permissions,
        events,
    }
}

// ---------------------------------------------------------------------------
// Local HTTP fixture server
// ---------------------------------------------------------------------------

struct ServerConfig {
    status: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
    delay: Option<Duration>,
    send_content_length: bool,
}

impl ServerConfig {
    fn new(status: &'static str, content_type: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            content_type,
            body: body.into(),
            delay: None,
            send_content_length: true,
        }
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    /// Omit `Content-Length` so the body is delimited by connection close;
    /// used to exercise the streaming body cap instead of the header pre-check.
    fn without_content_length(mut self) -> Self {
        self.send_content_length = false;
        self
    }
}

/// Serve exactly one HTTP/1.1 response on an ephemeral localhost port.
async fn spawn_server(config: ServerConfig) -> String {
    recording_server(config).await.0
}

async fn recording_server(
    config: ServerConfig,
) -> (String, tokio::sync::oneshot::Receiver<String>) {
    let (send, request_headers) = tokio::sync::oneshot::channel();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut request = Vec::new();
        let mut buffer = [0u8; 2048];
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        let _ = send.send(String::from_utf8(request).unwrap());
        if let Some(delay) = config.delay {
            tokio::time::sleep(delay).await;
        }
        let mut head = format!("HTTP/1.1 {}\r\nConnection: close\r\n", config.status);
        if !config.content_type.is_empty() {
            head.push_str(&format!("Content-Type: {}\r\n", config.content_type));
        }
        if config.send_content_length {
            head.push_str(&format!("Content-Length: {}\r\n", config.body.len()));
        }
        head.push_str("\r\n");
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(&config.body).await;
        let _ = stream.shutdown().await;
    });
    (format!("http://{address}/"), request_headers)
}

fn temp_context(permissions: Arc<Permissions>) -> (TempDir, ToolContext) {
    let temp = TempDir::new().unwrap();
    let ctx = context(temp.path(), permissions, EventBus::default());
    (temp, ctx)
}

// ---------------------------------------------------------------------------
// webfetch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn webfetch_converts_html_to_markdown_and_reports_metadata() {
    let url = spawn_server(ServerConfig::new(
        "200 OK",
        "text/html; charset=utf-8",
        "<!doctype html><html><body><h1>Hello World</h1>\
         <p>Some <strong>bold</strong> text and \
         <a href=\"https://example.com/docs\">a link</a>.</p></body></html>"
            .to_owned(),
    ))
    .await;
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions.clone());

    let output = WebfetchTool::new()
        .execute(json!({ "url": &url }), &ctx)
        .await
        .unwrap();

    assert!(!output.truncated);
    assert!(
        output.content.contains("# Hello World"),
        "markdown: {:?}",
        output.content
    );
    assert!(
        output
            .content
            .contains("[a link](https://example.com/docs)"),
        "markdown: {:?}",
        output.content
    );
    assert!(
        output.content.contains("**bold**"),
        "markdown: {:?}",
        output.content
    );
    assert!(
        !output.content.contains("<h1>"),
        "markdown: {:?}",
        output.content
    );
    assert_eq!(output.metadata["status"], json!(200));
    assert_eq!(
        output.metadata["content_type"],
        json!("text/html; charset=utf-8")
    );
    assert_eq!(output.metadata["truncated"], json!(false));
    assert_eq!(
        permissions.requests(),
        vec![(PermissionAction::Webfetch, url)]
    );
}

#[tokio::test]
async fn webfetch_passes_non_html_text_through_unchanged() {
    let body = "plain text line one\nline two with <angle brackets>\n";
    let url = spawn_server(ServerConfig::new(
        "200 OK",
        "text/plain; charset=utf-8",
        body.as_bytes().to_vec(),
    ))
    .await;
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions);

    let output = WebfetchTool::new()
        .execute(json!({ "url": &url }), &ctx)
        .await
        .unwrap();

    assert_eq!(output.content, body);
    assert!(!output.truncated);
    assert_eq!(output.metadata["truncated"], json!(false));
}

#[tokio::test]
async fn session_fetch_keeps_converted_text_until_redaction_and_keeps_the_permission_contract() {
    let html = format!(
        "<html><body><h1>Preview</h1><p>{}</p><p>last line</p></body></html>",
        "猫".repeat(20000)
    );
    let url = spawn_server(ServerConfig::new("200 OK", "text/html", html)).await;
    let tool = WebfetchTool::for_agent();
    let legacy = WebfetchTool::new();
    assert_eq!(tool.name(), legacy.name());
    assert_eq!(tool.permission_action(), legacy.permission_action());
    assert!(tool.is_read_only());
    assert_eq!(tool.definition().parameters, legacy.definition().parameters);
    assert!(tool.definition().description.contains("output://"));
    let (_temp, ctx) = temp_context(Permissions::allowing());
    let result = tool.execute(json!({"url":url}), &ctx).await.unwrap();
    assert!(result.content.starts_with("# Preview"));
    assert!(result.content.ends_with("last line"));
    assert_eq!(result.content.matches('猫').count(), 20000);
    assert!(!result.truncated);
    assert!(!result.metadata.to_string().contains("last line"));
}

#[tokio::test]
async fn webfetch_truncates_converted_html_above_32_kib_at_a_char_boundary() {
    let html = format!(
        "<html><body><h1>Big</h1><p>{}</p></body></html>",
        "é".repeat(20_000)
    );
    let url = spawn_server(ServerConfig::new("200 OK", "text/html", html)).await;
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions);

    let output = WebfetchTool::new()
        .execute(json!({ "url": &url }), &ctx)
        .await
        .unwrap();

    let marker = "\n\n... [response truncated to 32 KiB]";
    assert!(output.truncated);
    assert_eq!(output.metadata["truncated"], json!(true));
    assert!(
        output.content.len() <= MAX_TOOL_OUTPUT_BYTES,
        "content is {} bytes",
        output.content.len()
    );
    assert!(
        output.content.ends_with(marker),
        "content tail: {:?}",
        &output.content[output.content.len().saturating_sub(80)..]
    );
    let kept = &output.content[..output.content.len() - marker.len()];
    assert!(
        kept.starts_with("# Big"),
        "kept prefix: {:?}",
        &kept[..kept.len().min(20)]
    );
    assert!(kept.ends_with('é'), "kept must end on a complete character");
    assert!(kept.chars().filter(|character| *character == 'é').count() > 10_000);
}

#[tokio::test]
async fn webfetch_enforces_five_megabyte_body_limit() {
    let body = vec![b'a'; 5 * 1024 * 1024 + 1];
    let url =
        spawn_server(ServerConfig::new("200 OK", "text/plain", body).without_content_length())
            .await;
    let permissions = Permissions::allowing();
    let (temp, ctx) = temp_context(permissions);

    let error = WebfetchTool::new()
        .execute(json!({ "url": &url }), &ctx)
        .await
        .unwrap_err();

    match error {
        ToolError::Other(message) => {
            assert!(message.contains("5 MB"), "message: {message}");
            assert!(
                message.to_lowercase().contains("limit"),
                "message: {message}"
            );
        }
        other => panic!("expected Other, got {other:?}"),
    }
    assert_eq!(
        fs::read_dir(temp.path()).unwrap().count(),
        0,
        "webfetch must not write into the workspace"
    );
}

#[tokio::test]
async fn webfetch_maps_non_success_status_to_readable_error() {
    let url = spawn_server(ServerConfig::new(
        "404 Not Found",
        "text/plain",
        "missing".to_owned(),
    ))
    .await;
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions);

    let error = WebfetchTool::new()
        .execute(json!({ "url": &url }), &ctx)
        .await
        .unwrap_err();

    match error {
        ToolError::Other(message) => {
            assert!(message.contains("404"), "message: {message}");
            assert!(message.contains("HTTP status"), "message: {message}");
            assert!(message.contains(&url), "message: {message}");
        }
        other => panic!("expected Other, got {other:?}"),
    }
}

#[tokio::test]
async fn webfetch_maps_timeout_to_typed_timeout_error() {
    let url = spawn_server(
        ServerConfig::new("200 OK", "text/plain", "late".to_owned())
            .with_delay(Duration::from_millis(500)),
    )
    .await;
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions);

    let error = WebfetchTool::new()
        .execute(json!({ "url": &url, "timeout_ms": 50 }), &ctx)
        .await
        .unwrap_err();

    match error {
        ToolError::Timeout(message) => {
            assert!(message.contains("timed out"), "message: {message}");
            assert!(message.contains("50 ms"), "message: {message}");
            assert!(message.contains(&url), "message: {message}");
        }
        other => panic!("expected Timeout, got {other:?}"),
    }
}

#[tokio::test]
async fn webfetch_accepts_seconds_and_preserves_millisecond_timeout_behavior() {
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions.clone());
    let url = spawn_server(
        ServerConfig::new("200 OK", "text/plain", "late".to_owned())
            .with_delay(Duration::from_millis(500)),
    )
    .await;
    let error = WebfetchTool
        .execute(json!({"url": &url, "timeout":0.05}), &ctx)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ToolError::Timeout(ref msg) if msg.contains("50 ms")),
        "{error:?}"
    );
    for mut args in [json!({"timeout":120}), json!({"timeout_ms":120000})] {
        let base = spawn_server(ServerConfig::new("200 OK", "text/plain", "ok".to_owned())).await;
        let url = format!("{base}@example?q=user@example.com");
        args["url"] = json!(url);
        let output = WebfetchTool.execute(args, &ctx).await.unwrap();
        assert_eq!(output.content, "ok");
        assert_eq!(
            permissions.requests().last(),
            Some(&(PermissionAction::Webfetch, url))
        );
    }
}

#[tokio::test]
async fn webfetch_rejects_ambiguous_timeout_units_and_credentials_before_permission() {
    let permissions = Permissions::denying();
    let (_temp, ctx) = temp_context(permissions.clone());
    let schema = WebfetchTool.definition().parameters;
    assert_eq!(schema["properties"]["timeout"]["type"], "number");
    assert_eq!(schema["properties"]["timeout"]["maximum"], 120);
    assert_eq!(schema["properties"]["timeout_ms"]["maximum"], 120000);
    for mut args in [
        json!({"timeout_ms":1000, "timeout":1}),
        json!({"timeout":0}),
        json!({"timeout":-1}),
        json!({"timeout":120.001}),
        json!({"timeout_ms":120001}),
        json!({"timeout_ms":u64::MAX}),
    ] {
        args["url"] = json!("https://example.com/");
        let result = WebfetchTool.execute(args, &ctx).await;
        assert!(
            matches!(result, Err(ToolError::InvalidInput(_))),
            "{result:?}"
        );
    }
    for url in [
        "https://private-user:private-key@example.com/private-path",
        "http://private-user@example.com/",
        "https://:private-key@example.com/",
        "https://%70rivate-user@example.com/",
        "https://@example.com/",
    ] {
        let error = WebfetchTool
            .execute(json!({"url":url}), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(error, ToolError::InvalidInput(ref msg) if msg.contains("credentials")));
        assert!(!error.to_string().contains("private"));
        assert!(!error.to_string().contains("example.com"));
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn webfetch_maps_connection_failure_to_readable_error() {
    // Bind and immediately drop a listener so the port is (almost certainly)
    // closed: connecting yields a fast connection-refused error, no network.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let url = format!("http://{address}/");
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions);

    let error = WebfetchTool::new()
        .execute(json!({ "url": &url }), &ctx)
        .await
        .unwrap_err();

    match error {
        ToolError::Other(message) => {
            assert!(message.contains("failed to fetch"), "message: {message}");
            assert!(message.contains(&url), "message: {message}");
        }
        other => panic!("expected Other, got {other:?}"),
    }
}

#[tokio::test]
async fn webfetch_rejects_non_http_urls_before_permission() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), EventBus::default());

    for url in ["file:///etc/passwd", "ftp://example.com/file", "not a url"] {
        let error = WebfetchTool::new()
            .execute(json!({ "url": url }), &ctx)
            .await
            .unwrap_err();
        assert!(
            matches!(error, ToolError::InvalidInput(_)),
            "unexpected error for {url}: {error:?}"
        );
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn webfetch_denied_permission_returns_error_and_makes_no_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let url = format!("http://{address}/secret?x=1");
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), EventBus::default());

    let error = WebfetchTool::new()
        .execute(json!({ "url": &url }), &ctx)
        .await
        .unwrap_err();

    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Webfetch,
            target: url.clone(),
        }
    );
    assert_eq!(
        permissions.requests(),
        vec![(PermissionAction::Webfetch, url)]
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(150), listener.accept())
            .await
            .is_err(),
        "a denied webfetch must never connect to the server"
    );
}

#[tokio::test]
async fn webfetch_validates_argument_shape_and_exposes_metadata() {
    let temp = TempDir::new().unwrap();
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), EventBus::default());
    let tool = WebfetchTool::new();

    let error = tool.execute(json!({}), &ctx).await.unwrap_err();
    match error {
        ToolError::InvalidArguments(message) => {
            assert!(
                message.contains("missing field `url`"),
                "message: {message}"
            );
        }
        other => panic!("expected InvalidArguments, got {other:?}"),
    }

    for args in [
        json!({ "url": "https://example.com", "timeout_ms": -5 }),
        json!({ "url": "https://example.com", "timeout_ms": "soon" }),
        json!({ "url": 7 }),
    ] {
        let error = tool.execute(args, &ctx).await.unwrap_err();
        assert!(
            matches!(error, ToolError::InvalidArguments(_)),
            "unexpected error: {error:?}"
        );
    }

    let error = tool
        .execute(
            json!({ "url": "https://example.com", "timeout_ms": 0 }),
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, ToolError::InvalidInput(_)),
        "unexpected error: {error:?}"
    );
    assert!(permissions.requests().is_empty());

    assert_eq!(tool.name(), "webfetch");
    assert_eq!(tool.definition().name, "webfetch");
    assert_eq!(tool.permission_action(), Some(PermissionAction::Webfetch));
    assert!(tool.is_read_only());
    assert!(tool
        .affected_paths(&json!({ "url": "https://example.com" }))
        .is_empty());
    let schema = tool.definition().parameters;
    assert_eq!(schema["required"], json!(["url"]));
    assert_eq!(schema["properties"]["timeout_ms"]["type"], json!("integer"));
}

// ---------------------------------------------------------------------------
// todowrite
// ---------------------------------------------------------------------------

#[tokio::test]
async fn todowrite_publishes_event_and_metadata_for_all_statuses() {
    let temp = TempDir::new().unwrap();
    let events = EventBus::default();
    let mut receiver = events.subscribe();
    // Denying requester proves the internal tool never calls check_permission.
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), events);

    let todos = json!([
        { "id": "a", "content": "Plan the work", "status": "pending" },
        { "id": "b", "content": "Implement it", "status": "in_progress" },
        { "id": "c", "content": "Test it", "status": "completed" },
        { "id": "d", "content": "Drop it", "status": "cancelled" }
    ]);
    let output = TodoWriteTool::new()
        .execute(json!({ "todos": todos.clone() }), &ctx)
        .await
        .unwrap();

    assert!(!output.truncated);
    assert!(output.diff.is_none());
    assert_eq!(output.metadata["todos"], todos);
    assert!(
        output.content.contains("1/4 completed"),
        "content: {}",
        output.content
    );
    assert!(output.content.contains("1 in progress"));
    assert!(output.content.contains("1 pending"));
    assert!(output.content.contains("1 cancelled"));
    assert!(permissions.requests().is_empty());

    let expected: Vec<TodoItem> = serde_json::from_value(todos).unwrap();
    assert_eq!(
        expected.iter().map(|todo| todo.status).collect::<Vec<_>>(),
        vec![
            TodoStatus::Pending,
            TodoStatus::InProgress,
            TodoStatus::Completed,
            TodoStatus::Cancelled,
        ]
    );
    let event = receiver.try_recv().unwrap();
    assert_eq!(
        event,
        AgentEvent::TodoListUpdated {
            session_id: ctx.session_id,
            todos: expected,
        }
    );
}

#[tokio::test]
async fn todowrite_empty_list_clears_todos() {
    let temp = TempDir::new().unwrap();
    let events = EventBus::default();
    let mut receiver = events.subscribe();
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), events);

    let output = TodoWriteTool::new()
        .execute(json!({ "todos": [] }), &ctx)
        .await
        .unwrap();

    assert_eq!(output.metadata["todos"], json!([]));
    assert!(output.content.to_lowercase().contains("cleared"));
    assert!(!output.truncated);
    assert_eq!(
        receiver.try_recv().unwrap(),
        AgentEvent::TodoListUpdated {
            session_id: ctx.session_id,
            todos: Vec::new(),
        }
    );
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn todowrite_rejects_invalid_status_duplicate_ids_and_malformed_shape() {
    let temp = TempDir::new().unwrap();
    let events = EventBus::default();
    let mut receiver = events.subscribe();
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), events);
    let tool = TodoWriteTool::new();

    let error = tool
        .execute(
            json!({ "todos": [{ "id": "a", "content": "x", "status": "blocked" }] }),
            &ctx,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(error, ToolError::InvalidArguments(_)),
        "unexpected: {error:?}"
    );

    let error = tool
        .execute(json!({ "todos": [{ "id": "a", "content": "x" }] }), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolError::InvalidArguments(_)));

    let error = tool.execute(json!({}), &ctx).await.unwrap_err();
    match error {
        ToolError::InvalidArguments(message) => {
            assert!(
                message.contains("missing field `todos`"),
                "message: {message}"
            );
        }
        other => panic!("expected InvalidArguments, got {other:?}"),
    }

    let error = tool
        .execute(
            json!({ "todos": [
                { "id": "dup", "content": "one", "status": "pending" },
                { "id": "dup", "content": "two", "status": "completed" }
            ] }),
            &ctx,
        )
        .await
        .unwrap_err();
    match error {
        ToolError::InvalidInput(message) => {
            assert!(message.contains("duplicate"), "message: {message}");
            assert!(message.contains("dup"), "message: {message}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }

    assert!(permissions.requests().is_empty());
    assert!(
        receiver.try_recv().is_err(),
        "rejected calls must not publish TodoListUpdated"
    );
}

#[tokio::test]
async fn todowrite_exposes_internal_tool_metadata() {
    let tool = TodoWriteTool::new();
    assert_eq!(tool.name(), "todowrite");
    assert_eq!(tool.definition().name, "todowrite");
    assert_eq!(tool.permission_action(), None);
    assert!(tool.is_read_only());
    assert!(tool.affected_paths(&json!({ "todos": [] })).is_empty());
    let schema = tool.definition().parameters;
    assert_eq!(schema["required"], json!(["todos"]));
    assert_eq!(
        schema["properties"]["todos"]["items"]["properties"]["status"]["enum"],
        json!(["pending", "in_progress", "completed", "cancelled"])
    );
}

// ---------------------------------------------------------------------------
// truncate
// ---------------------------------------------------------------------------

#[test]
fn truncate_small_output_is_untouched_and_writes_no_file() {
    let temp = TempDir::new().unwrap();
    let output_dir = temp.path().join("outputs");
    let small = "line one\nline two\n".to_owned();

    let result = truncate_tool_output_to(&small, "call-small", &output_dir).unwrap();

    assert_eq!(
        result,
        TruncatedOutput {
            content: small,
            truncated: false,
            full_output_path: None,
        }
    );
    assert!(
        !output_dir.exists(),
        "no output directory (or file) may be created when output fits"
    );
}

#[test]
fn truncate_boundary_at_caps_is_left_untouched() {
    let temp = TempDir::new().unwrap();
    let output_dir = temp.path().join("outputs");

    let exact_lines: String = (0..MAX_TOOL_OUTPUT_LINES)
        .map(|index| format!("line {index:03}\n"))
        .collect();
    let result = truncate_tool_output_to(&exact_lines, "call-exact-lines", &output_dir).unwrap();
    assert!(!result.truncated);
    assert_eq!(result.content, exact_lines);
    assert!(result.full_output_path.is_none());

    let exact_bytes = "a".repeat(MAX_TOOL_OUTPUT_BYTES);
    let result = truncate_tool_output_to(&exact_bytes, "call-exact-bytes", &output_dir).unwrap();
    assert!(!result.truncated);
    assert_eq!(result.content, exact_bytes);
    assert!(result.full_output_path.is_none());

    assert!(!output_dir.exists());
}

#[test]
fn truncate_over_200_lines_keeps_head_and_tail_within_caps() {
    let temp = TempDir::new().unwrap();
    let output_dir = temp.path().join("outputs");
    let full: String = (0..300).map(|index| format!("line {index:03}\n")).collect();

    let result = truncate_tool_output_to(&full, "call-lines", &output_dir).unwrap();

    assert!(result.truncated);
    let saved = output_dir.join("call-lines.txt");
    assert_eq!(result.full_output_path.as_deref(), Some(saved.as_path()));
    assert_eq!(fs::read_to_string(&saved).unwrap(), full);
    let saved_display = normalize_path(&saved);
    assert!(
        result.content.contains(&saved_display),
        "content must include saved path {saved_display}: {}",
        result.content
    );
    assert!(result.content.to_lowercase().contains("truncated"));
    assert!(result.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
    assert!(result.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    assert!(result.content.starts_with("line 000\n"));
    assert!(result.content.ends_with("\nline 299"));
    assert!(
        !result.content.contains("line 150"),
        "middle lines must be replaced by the truncation marker"
    );
    assert!(
        result.content.starts_with("line 000\nline 001\n"),
        "head must start at the first line"
    );
    assert!(
        result.content.ends_with("line 298\nline 299"),
        "tail must end at the last line"
    );
}

#[test]
fn truncate_over_32_kib_keeps_head_and_tail_within_byte_cap() {
    let temp = TempDir::new().unwrap();
    let output_dir = temp.path().join("outputs");
    let mut full = String::new();
    for index in 0..40 {
        full.push_str(&format!("line {index:02} "));
        full.push_str(&"é".repeat(1000));
        full.push('\n');
    }
    assert!(full.len() > MAX_TOOL_OUTPUT_BYTES);
    assert!(full.lines().count() <= MAX_TOOL_OUTPUT_LINES);

    let result = truncate_tool_output_to(&full, "call-bytes", &output_dir).unwrap();

    assert!(result.truncated);
    assert!(
        result.content.len() <= MAX_TOOL_OUTPUT_BYTES,
        "content is {} bytes",
        result.content.len()
    );
    assert!(result.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
    assert!(result.content.to_lowercase().contains("truncated"));
    assert!(result.content.starts_with("line 00 "));
    assert!(result.content.contains("line 39 "));
    assert!(
        result.content.ends_with(&"é".repeat(1000)),
        "tail must end with the complete last line"
    );
    let first_line: String = result
        .content
        .chars()
        .take_while(|ch| *ch != '\n')
        .collect();
    assert!(first_line.starts_with("line 00 "));
    assert!(
        first_line.ends_with('é'),
        "head must end on a char boundary"
    );
    let saved = result.full_output_path.clone().unwrap();
    assert_eq!(saved, output_dir.join("call-bytes.txt"));
    assert_eq!(fs::read_to_string(&saved).unwrap(), full);
}

#[test]
fn truncate_single_oversized_line_keeps_head_and_tail() {
    let temp = TempDir::new().unwrap();
    let output_dir = temp.path().join("outputs");
    let full = format!("HEAD{}TAIL", "x".repeat(40_000));

    let result = truncate_tool_output_to(&full, "call-oneline", &output_dir).unwrap();

    assert!(result.truncated);
    assert!(result.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    assert_eq!(result.content.lines().count(), 3);
    assert!(result.content.starts_with("HEADx"));
    assert!(result.content.ends_with("xTAIL"));
    assert!(result.content.to_lowercase().contains("truncated"));
    let saved = output_dir.join("call-oneline.txt");
    assert!(
        result.content.contains(&normalize_path(&saved)),
        "content must include saved path: {}",
        result.content
    );
    assert_eq!(fs::read_to_string(&saved).unwrap(), full);
}

#[test]
fn truncate_sanitizes_call_id_to_a_safe_file_name() {
    let temp = TempDir::new().unwrap();
    let output_dir = temp.path().join("outputs");
    let full: String = (0..250).map(|index| format!("row {index}\n")).collect();

    let result = truncate_tool_output_to(&full, "../../escape/attempt 1", &output_dir).unwrap();

    let saved = result.full_output_path.clone().unwrap();
    assert_eq!(saved.parent(), Some(output_dir.as_path()));
    let file_name = saved.file_name().unwrap().to_string_lossy().into_owned();
    assert!(file_name.ends_with(".txt"), "file name: {file_name}");
    assert!(
        file_name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.'),
        "file name has unsafe characters: {file_name}"
    );
    assert_eq!(fs::read_to_string(&saved).unwrap(), full);
    assert!(result.content.contains(&normalize_path(&saved)));
    assert!(
        !temp.path().join("escape").exists(),
        "call_id must not escape the output directory"
    );

    // An empty call id still produces a regular file under output_dir.
    let empty_id = truncate_tool_output_to(&full, "", &output_dir).unwrap();
    let empty_saved = empty_id.full_output_path.clone().unwrap();
    assert_eq!(empty_saved.parent(), Some(output_dir.as_path()));
    assert_eq!(empty_saved.file_name().unwrap(), "output.txt");
}

#[test]
fn truncate_tool_output_small_output_writes_nothing() {
    let call_id = format!("b2-small-{}", Uuid::new_v4());
    let result = truncate_tool_output("tiny output", &call_id).unwrap();

    assert!(!result.truncated);
    assert!(result.full_output_path.is_none());
    assert_eq!(result.content, "tiny output");
    let expected = std::env::temp_dir()
        .join("opencode-rs")
        .join("outputs")
        .join(format!("{call_id}.txt"));
    assert!(
        !expected.exists(),
        "small output must not create {}",
        expected.display()
    );
}

#[test]
fn truncate_tool_output_large_output_writes_full_file_under_system_temp_dir() {
    let call_id = format!("b2-public-{}", Uuid::new_v4());
    let full: String = (0..250).map(|index| format!("line {index:03}\n")).collect();

    let result = truncate_tool_output(&full, &call_id).unwrap();

    assert!(result.truncated);
    let saved = result.full_output_path.clone().unwrap();
    let expected_dir = std::env::temp_dir().join("opencode-rs").join("outputs");
    assert_eq!(saved, expected_dir.join(format!("{call_id}.txt")));
    assert_eq!(fs::read_to_string(&saved).unwrap(), full);
    let saved_display = normalize_path(&saved);
    assert!(
        result.content.contains(&saved_display),
        "content must include saved path {saved_display}"
    );
    assert!(result.content.len() <= MAX_TOOL_OUTPUT_BYTES);
    assert!(result.content.lines().count() <= MAX_TOOL_OUTPUT_LINES);
    let _ = fs::remove_file(&saved);
}

#[tokio::test]
async fn webfetch_does_not_follow_redirects_to_an_unapproved_origin() {
    // Target server that must never be contacted.
    let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_address = target_listener.local_addr().unwrap();

    // Redirecting server: allowed URL answers with a 302 to the target.
    let redirect_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let redirect_address = redirect_listener.local_addr().unwrap();
    let redirect_body = format!(
        "HTTP/1.1 302 Found\r\nLocation: http://{target_address}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    tokio::spawn(async move {
        let Ok((mut stream, _)) = redirect_listener.accept().await else {
            return;
        };
        let mut request = [0u8; 2048];
        let _ = stream.read(&mut request).await;
        let _ = stream.write_all(redirect_body.as_bytes()).await;
        let _ = stream.shutdown().await;
    });

    let redirect_url = format!("http://{redirect_address}/start");
    let permissions = Permissions::allowing();
    let (_temp, ctx) = temp_context(permissions.clone());

    let error = WebfetchTool::new()
        .execute(json!({ "url": &redirect_url }), &ctx)
        .await
        .expect_err("a redirect must be blocked, not followed");

    match error {
        ToolError::Other(message) => {
            assert!(
                message.contains("redirected"),
                "error should mention the redirect: {message}"
            );
            assert!(
                message.contains("fetch the final URL directly"),
                "error should tell the caller how to proceed: {message}"
            );
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }

    // The redirect target was never fetched, and the only permission request
    // was for the original URL.
    assert!(
        tokio::time::timeout(Duration::from_millis(150), target_listener.accept())
            .await
            .is_err(),
        "redirect target must never be contacted"
    );
    assert_eq!(
        permissions.requests(),
        vec![(PermissionAction::Webfetch, redirect_url)]
    );
}

#[tokio::test]
async fn webfetch_negotiates_formats_and_omits_hidden_subtrees_from_readable_html() {
    let html = concat!(
        "<html><body><h1>Résumé &amp; 東京</h1>",
        "<p>Co<strong>de</strong> <a href='/link'>link</a> 🚀</p>",
        "<script>hidden script</script><style>hidden CSS</style>",
        "<iframe>hidden frame</iframe><noscript>hidden fallback</noscript>",
        "<object><b>hidden nested content</b></object><embed src='hidden embed'>",
        "<p>After<br>break</p></body></html>"
    );
    let (_temp, ctx) = temp_context(Permissions::allowing());
    for (format, preferred) in [
        (None, "text/markdown"),
        (Some("markdown"), "text/markdown"),
        (Some("text"), "text/plain"),
        (Some("html"), "text/html"),
    ] {
        let (url, headers) = recording_server(ServerConfig::new(
            "200 OK",
            "TeXt/HTML; charset=UTF-8",
            html,
        ))
        .await;
        let mut args = json!({"url":url});
        if let Some(format) = format {
            args["format"] = json!(format);
        }
        let out = WebfetchTool::new().execute(args, &ctx).await.unwrap();
        let headers = headers.await.unwrap().to_ascii_lowercase();
        assert!(
            headers
                .lines()
                .any(|line| line.starts_with(&format!("accept: {preferred};q=1.0,"))),
            "{headers}"
        );
        assert_eq!(out.metadata["format"], format.unwrap_or("markdown"));
        assert_eq!(out.metadata["bytes"], html.len());
        if format == Some("html") {
            assert_eq!(out.content, html);
            continue;
        }
        assert!(!out.content.contains("hidden"), "{}", out.content);
        assert!(out.content.contains("東京"));
        assert!(out.content.contains("🚀"));
        assert!(out.content.contains("After"));
        if format == Some("text") {
            assert_eq!(out.content, "Résumé & 東京\nCode link 🚀\nAfter\nbreak");
        } else {
            assert!(out.content.contains("# Résumé"));
            assert!(out.content.contains("[link](/link)"));
            assert!(out.content.contains("**de**"));
        }
    }
}

#[tokio::test]
async fn webfetch_sniffs_missing_type_handles_xhtml_and_preserves_other_text() {
    let (_temp, ctx) = temp_context(Permissions::allowing());
    let html = "<html><body><p>Café &amp; 茶</p></body></html>";
    for mime in [
        "",
        "application/xhtml+xml; charset=utf-8",
        "text/plain; note=html",
        "application/vnd.test+json",
        "application/xml",
        "image/svg+xml",
        "text/markdown",
        "application/javascript",
    ] {
        let url = spawn_server(ServerConfig::new("200 OK", mime, html)).await;
        let out = WebfetchTool::new()
            .execute(json!({"url":url, "format":"text"}), &ctx)
            .await
            .unwrap();
        let expected = if mime.is_empty() || mime.starts_with("application/xhtml") {
            "Café & 茶"
        } else {
            html
        };
        assert_eq!(out.content, expected, "{mime}");
    }
}

#[tokio::test]
async fn webfetch_rejects_binary_types_and_payloads_without_exposing_secrets() {
    let (_temp, ctx) = temp_context(Permissions::allowing());
    for (mime, bytes, reason) in [
        ("image/png", b"".as_slice(), "content type"),
        ("application/pdf", b"", "content type"),
        (
            "application/octet-stream; token=private-token",
            b"",
            "content type",
        ),
        ("audio/mpeg", b"", "content type"),
        ("video/mp4", b"", "content type"),
        ("text/plain", b"before\0after", "binary"),
        ("text/html", b"\xff\xfe", "binary"),
        ("application/json", b"\x1b[31m", "binary"),
        ("", b"%PDF-1.4", "binary"),
    ] {
        let mut body = bytes.to_vec();
        body.extend_from_slice(b"private-contents");
        let url = spawn_server(ServerConfig::new("200 OK", mime, body)).await;
        let error = WebfetchTool::new()
            .execute(
                json!({"url":format!("{url}private-path?token=private-token"), "format":"html"}),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(reason) && !error.contains("private-"),
            "{error}"
        );
    }
    for status in ["404 Not Found", "302 Found"] {
        let url = spawn_server(ServerConfig::new(status, "text/plain", "private-contents")).await;
        let error = WebfetchTool::new()
            .execute(
                json!({"url":format!("{url}private-path?token=private-token")}),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(!error.contains("private-"), "{error}");
    }
}

#[tokio::test]
async fn webfetch_formats_preserve_body_limit_and_unicode_output_cap() {
    let (_temp, ctx) = temp_context(Permissions::allowing());
    for format in ["html", "text"] {
        let html = format!("<p>{}</p>", "東京🦀".repeat(5_000));
        let url = spawn_server(ServerConfig::new("200 OK", "text/html", html)).await;
        let out = WebfetchTool::new()
            .execute(json!({"url":url,"format":format}), &ctx)
            .await
            .unwrap();
        assert!(out.truncated);
        assert!(out.content.len() <= MAX_TOOL_OUTPUT_BYTES);
        assert!(out.content.ends_with("... [response truncated to 32 KiB]"));
        assert_eq!(out.content.starts_with("<p>"), format == "html");
    }
    let url = spawn_server(ServerConfig::new(
        "200 OK",
        "text/html",
        vec![b'x'; 5 * 1024 * 1024 + 1],
    ))
    .await;
    let error = WebfetchTool::new()
        .execute(json!({"url":url,"format":"html"}), &ctx)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("5 MB"));
}

#[tokio::test]
async fn webfetch_invalid_formats_never_request_permission() {
    let permissions = Permissions::denying();
    let (_temp, ctx) = temp_context(permissions.clone());
    let tool = WebfetchTool::new();
    let schema = tool.definition().parameters;
    assert_eq!(
        schema["properties"]["format"]["enum"],
        json!(["text", "markdown", "html"])
    );
    assert_eq!(schema["properties"]["format"]["default"], "markdown");
    for format in [json!("pdf"), json!(""), json!(null), json!(1)] {
        let err = tool
            .execute(json!({"url":"https://example.com","format":format}), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, ToolError::InvalidArguments(_)));
    }
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn webfetch_deep_markup_falls_back_to_text_and_decoded_control_bytes_are_rejected() {
    let (_temp, ctx) = temp_context(Permissions::allowing());
    let html = format!(
        "{}<p>Visible λ</p><script>hidden</script>{}",
        "<div>".repeat(512),
        "</div>".repeat(512)
    );
    let url = spawn_server(ServerConfig::new("200 OK", "text/html", html)).await;
    let out = WebfetchTool::new()
        .execute(json!({"url":url}), &ctx)
        .await
        .unwrap();
    assert!(out.content.contains("plain text"));
    assert!(out.content.ends_with("Visible λ"));
    assert!(!out.content.contains("hidden"));
    let url = spawn_server(ServerConfig::new(
        "200 OK",
        "text/html",
        "<p>&#27;[31mprivate</p>",
    ))
    .await;
    let err = WebfetchTool::new()
        .execute(json!({"url":url,"format":"text"}), &ctx)
        .await
        .unwrap_err();
    assert!(!err.to_string().contains("private"));
    assert!(err.to_string().contains("binary"));
}

#[tokio::test]
async fn todowrite_supports_omitted_and_mixed_ids_and_names_active_items() {
    let temp = TempDir::new().unwrap();
    let events = EventBus::default();
    let mut receiver = events.subscribe();
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), events);
    let tool = TodoWriteTool::new();
    assert_eq!(
        tool.definition().parameters["properties"]["todos"]["items"]["required"],
        json!(["content", "status"])
    );
    let input = json!({"todos":[
       {"content":"Review \"module\"","status":"in_progress"},
       {"content":"Run checks","id":"todo-1","status":"pending"},
       {"content":"Review \"module\"","status":"completed"}
    ]});
    let output = tool.execute(input.clone(), &ctx).await.unwrap();
    let expected = json!([
         {"content":"Review \"module\"","status":"in_progress","id":"todo-2"},
         {"content":"Run checks","status":"pending","id":"todo-1"},
         {"content":"Review \"module\"","status":"completed","id":"todo-3"}
    ]);
    assert_eq!(output.metadata["todos"], expected);
    assert_eq!(
        output.content,
        r#"Todos updated: 1/3 completed, 1 in progress, 1 pending. In progress: "Review \"module\"""#
    );
    let event = receiver.try_recv().unwrap();
    assert!(
        matches!(event,AgentEvent::TodoListUpdated{session_id,todos} if session_id==ctx.session_id && json!(todos)==expected)
    );
    assert_eq!(
        tool.execute(input, &ctx).await.unwrap().metadata["todos"],
        expected
    );
    assert!(permissions.requests().is_empty());
}

#[test]
fn todowrite_normalization_preserves_the_exact_label_budget_and_bounds_stored_ids() {
    use opencode_core::agent::parse_todo_list;
    let mut labels = vec![json!({"content":"🦀".repeat(256),"status":"pending"}); 32];
    let parsed = parse_todo_list(&json!({"todos":labels})).unwrap();
    let normalized = json!({"todos":parsed});
    assert_eq!(
        json!(parse_todo_list(&normalized).unwrap()),
        normalized["todos"]
    );
    labels.push(json!({"content":"x","status":"completed"}));
    assert!(parse_todo_list(&json!({"todos":labels})).is_err());
    let mut rows: Vec<_> = (0..64)
        .map(|i| json!({"id":format!("{i:0256}"),"content":"x","status":"pending"}))
        .collect();
    assert!(parse_todo_list(&json!({"todos":rows})).is_ok());
    rows.push(json!({"content":"last","status":"pending"}));
    assert!(parse_todo_list(&json!({"todos":rows})).is_err());
}

#[tokio::test]
async fn todowrite_rejects_invalid_ids_and_multiline_or_oversized_labels_without_events() {
    let temp = TempDir::new().unwrap();
    let events = EventBus::default();
    let mut receiver = events.subscribe();
    let permissions = Permissions::denying();
    let ctx = context(temp.path(), permissions.clone(), events);
    let tool = TodoWriteTool::new();
    for id in [
        serde_json::Value::Null,
        json!(1),
        json!(""),
        json!("   "),
        json!("break\nline"),
        json!("x".repeat(257)),
    ] {
        assert!(tool
            .execute(
                json!({"todos":[{"id":id,"content":"task","status":"pending"}]}),
                &ctx
            )
            .await
            .is_err());
    }
    for label in [
        "".to_owned(),
        "line\nbreak".to_owned(),
        "🦀".repeat(257),
        "unsafe\u{202e}".to_owned(),
    ] {
        assert!(tool
            .execute(
                json!({"todos":[{"content":label,"status":"pending"}]}),
                &ctx
            )
            .await
            .is_err());
    }
    let too_many = vec![json!({"content":"x","status":"pending"}); 513];
    assert!(tool.execute(json!({"todos":too_many}), &ctx).await.is_err());
    assert!(receiver.try_recv().is_err());
    assert!(permissions.requests().is_empty());
}

#[tokio::test]
async fn webfetch_markdown_keeps_version_numbers_and_command_flags_in_prose() {
    let html="<p>1.2.3 and 20.0.1</p><p>--dry-run or -v and +nightly</p><p>See #1234.</p><pre><code>--output -1</code></pre>";
    let url = spawn_server(ServerConfig::new("200 OK", "text/html", html.as_bytes())).await;
    let (_temp, ctx) = temp_context(Permissions::allowing());
    let output = WebfetchTool::new()
        .execute(json!({"url":url}), &ctx)
        .await
        .unwrap();
    for expected in [
        "1.2.3 and 20.0.1",
        "--dry-run or -v and +nightly",
        "See #1234.",
        "--output -1",
    ] {
        assert!(output.content.contains(expected), "{:?}", output.content);
    }
}

#[tokio::test]
async fn webfetch_cancelled_before_or_during_approval_never_connects() {
    struct CancelOnRequest(CancellationToken, bool);
    #[async_trait]
    impl PermissionRequester for CancelOnRequest {
        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            assert_eq!(request.action, PermissionAction::Webfetch);
            self.0.cancel();
            if self.1 {
                std::future::pending::<()>().await;
            }
            Ok(PermissionDecision::Allow)
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let args = json!({"url":format!("http://{}/",listener.local_addr().unwrap())});
    let permissions = Permissions::allowing();
    let (_root, ctx) = temp_context(permissions.clone());
    ctx.cancel.cancel();
    assert!(matches!(
        WebfetchTool.execute(args.clone(), &ctx).await,
        Err(ToolError::Cancelled)
    ));
    assert!(permissions.requests().is_empty());
    for pending in [true, false] {
        let (_root, mut ctx) = temp_context(Permissions::allowing());
        ctx.permission_requester = Arc::new(CancelOnRequest(ctx.cancel.clone(), pending));
        let result = tokio::select! {
            _ = listener.accept() => panic!("cancelled permission reached the server"),
            result = tokio::time::timeout(Duration::from_secs(3),WebfetchTool.execute(args.clone(),&ctx))=>result,
        };
        assert!(matches!(result, Ok(Err(ToolError::Cancelled))));
    }
}

#[tokio::test]
async fn webfetch_cancels_silent_headers_and_incomplete_bodies_without_waiting_for_timeout() {
    for body_started in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let args = json!({"url":format!("http://{}/",listener.local_addr().unwrap()),"timeout":90});
        let permissions = Permissions::allowing();
        let (_root, ctx) = temp_context(permissions.clone());
        let cancel = ctx.cancel.clone();
        let task = tokio::spawn(async move { WebfetchTool.execute(args, &ctx).await });
        let (mut client, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            headers.push(
                tokio::time::timeout(Duration::from_secs(5), client.read_u8())
                    .await
                    .unwrap()
                    .unwrap(),
            );
            assert!(headers.len() < 8192);
        }
        if body_started {
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nContent-Type: text/plain\r\n\r\npartial").await.unwrap();
            tokio::task::yield_now().await;
        }
        assert!(!task.is_finished());
        cancel.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(outcome, Err(ToolError::Cancelled)));
        assert_eq!(permissions.requests().len(), 1);
        // Dropping an unfinished HTTP/1 response closes its connection.
        // Windows may signal a reset rather than an EOF here.
        let mut extra = [0u8; 1];
        let closed = tokio::time::timeout(Duration::from_secs(5), client.read(&mut extra))
            .await
            .unwrap();
        assert!(matches!(closed, Ok(0) | Err(_)));
    }
}
