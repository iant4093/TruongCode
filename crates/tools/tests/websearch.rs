//! T110 offline tests for the `websearch` tool and its Tavily/Exa client.
//!
//! Every HTTP interaction goes to a local `tokio::net::TcpListener` fixture
//! server (ephemeral `127.0.0.1` port); no real network or API key is used.
//! Key-source tests use the in-memory env-secret provider plus a serialized
//! process-env lock, so ambient `TAVILY_API_KEY` / `EXA_API_KEY` values on a
//! developer machine cannot leak into the assertions.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::agent::{NoopFileTracker, NoopSnapshotManager};
use opencode_core::event::EventBus;
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_tools::env_secrets::{FailingEnvSecrets, StaticEnvSecrets};
use opencode_tools::websearch::{
    WebsearchClient, WebsearchPreference, WebsearchProvider, WebsearchTool, EXA_API_KEY_ENV,
    NO_RESULTS_MESSAGE, TAVILY_API_KEY_ENV, TEST_MAX_QUERY_CHARS,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Process-env lock (the only tests that read process env take it)
// ---------------------------------------------------------------------------

static ENV_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());

/// Serializes tests that exercise process-env key fallback and restores the
/// ambient `TAVILY_API_KEY` / `EXA_API_KEY` values on drop, so tests are
/// hermetic even on a machine that has real keys exported.
struct EnvLock {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    previous_tavily: Option<std::ffi::OsString>,
    previous_exa: Option<std::ffi::OsString>,
}

impl EnvLock {
    async fn clean() -> Self {
        Self::with(None, None).await
    }

    async fn with(tavily: Option<&str>, exa: Option<&str>) -> Self {
        let guard = ENV_LOCK.lock().await;
        let previous_tavily = std::env::var_os(TAVILY_API_KEY_ENV);
        let previous_exa = std::env::var_os(EXA_API_KEY_ENV);
        match tavily {
            Some(value) => std::env::set_var(TAVILY_API_KEY_ENV, value),
            None => std::env::remove_var(TAVILY_API_KEY_ENV),
        }
        match exa {
            Some(value) => std::env::set_var(EXA_API_KEY_ENV, value),
            None => std::env::remove_var(EXA_API_KEY_ENV),
        }
        Self {
            _guard: guard,
            previous_tavily,
            previous_exa,
        }
    }
}

impl Drop for EnvLock {
    fn drop(&mut self) {
        match &self.previous_tavily {
            Some(value) => std::env::set_var(TAVILY_API_KEY_ENV, value),
            None => std::env::remove_var(TAVILY_API_KEY_ENV),
        }
        match &self.previous_exa {
            Some(value) => std::env::set_var(EXA_API_KEY_ENV, value),
            None => std::env::remove_var(EXA_API_KEY_ENV),
        }
    }
}

// ---------------------------------------------------------------------------
// Permissions + ToolContext test doubles
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RecordingPermissions {
    decision: PermissionDecision,
    requests: Arc<Mutex<Vec<(PermissionAction, String)>>>,
}

impl RecordingPermissions {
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
impl PermissionRequester for RecordingPermissions {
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

fn context(
    root: &Path,
    mode: AgentMode,
    permissions: Arc<dyn PermissionRequester>,
    cancel: CancellationToken,
) -> ToolContext {
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "websearch-test-call".to_owned(),
        workspace_root: root.to_path_buf(),
        working_dir: root.to_path_buf(),
        agent_mode: mode,
        cancel,
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: permissions,
        events: EventBus::default(),
    }
}

fn allowing_context(mode: AgentMode) -> (TempDir, ToolContext, Arc<RecordingPermissions>) {
    let temp = TempDir::new().unwrap();
    let permissions = RecordingPermissions::allowing();
    let ctx = context(
        temp.path(),
        mode,
        permissions.clone(),
        CancellationToken::new(),
    );
    (temp, ctx, permissions)
}

// ---------------------------------------------------------------------------
// Loopback HTTP fixture server
// ---------------------------------------------------------------------------

struct MockResponse {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    delay: Option<Duration>,
    send_content_length: bool,
    extra_headers: Vec<(&'static str, String)>,
}

impl MockResponse {
    fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into(),
            delay: None,
            send_content_length: true,
            extra_headers: Vec::new(),
        }
    }

    fn ok_json(body: impl Into<Vec<u8>>) -> Self {
        Self::json(200, body)
    }

    fn sse(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            content_type: "text/event-stream",
            body: body.into(),
            delay: None,
            send_content_length: true,
            extra_headers: Vec::new(),
        }
    }

    fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    fn without_content_length(mut self) -> Self {
        self.send_content_length = false;
        self
    }

    fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.extra_headers.push((name, value.into()));
        self
    }
}

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|error| {
            panic!("recorded request body is not JSON ({error}): {}", self.body)
        })
    }
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: JoinHandle<()>,
}

impl MockServer {
    async fn start(responses: Vec<MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let queue: Arc<Mutex<VecDeque<MockResponse>>> =
            Arc::new(Mutex::new(responses.into_iter().collect()));
        let requests: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let request_log = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let request = read_request(&mut stream).await;
                if let Some(request) = request {
                    request_log.lock().unwrap().push(request);
                }
                let response = queue.lock().unwrap().pop_front();
                match response {
                    Some(response) => write_response(&mut stream, &response).await,
                    None => {
                        let fallback = MockResponse::json(
                            500,
                            json!({"error": "unexpected mock-server request"}).to_string(),
                        );
                        write_response(&mut stream, &fallback).await;
                    }
                }
            }
        });
        Self {
            base_url: format!("http://{address}"),
            requests,
            handle,
        }
    }

    fn search_url(&self) -> String {
        format!("{}/search", self.base_url)
    }

    fn mcp_url(&self) -> String {
        format!("{}/mcp", self.base_url)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn shutdown(&self) {
        self.handle.abort();
    }
}

/// Read one HTTP/1.1 request (head + Content-Length body). Returns `None` when
/// the connection closes before a full request head is available.
async fn read_request(stream: &mut tokio::net::TcpStream) -> Option<RecordedRequest> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > 256 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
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
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body_end = (body_start + content_length).min(buffer.len());
    let body = String::from_utf8_lossy(&buffer[body_start..body_end]).into_owned();
    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

async fn write_response(stream: &mut tokio::net::TcpStream, response: &MockResponse) {
    if let Some(delay) = response.delay {
        tokio::time::sleep(delay).await;
    }
    let reason = match response.status {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nConnection: close\r\n",
        response.status, response.content_type
    );
    if response.send_content_length {
        head.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
    }
    for (name, value) in &response.extra_headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&response.body).await;
    let _ = stream.shutdown().await;
}

fn tool_for(tavily: &MockServer, exa: &MockServer) -> WebsearchTool {
    WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_keys(None, None)
}

fn client_for(tavily: &MockServer, exa: &MockServer) -> WebsearchClient {
    WebsearchClient::with_endpoints(tavily.search_url(), exa.mcp_url())
}

// ---------------------------------------------------------------------------
// Provider payload helpers
// ---------------------------------------------------------------------------

fn tavily_ok(hits: Value) -> MockResponse {
    MockResponse::ok_json(json!({"query": "q", "results": hits}).to_string())
}

fn exa_mcp_message(text: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {"content": [{"type": "text", "text": text}]}
    })
}

/// Exa SSE body with a preceding server notification and no final blank line,
/// exercising response discovery and the end-of-stream flush.
fn exa_sse_with_notification(text: &str) -> String {
    let notification = json!({
        "jsonrpc": "2.0",
        "method": "notifications/progress",
        "params": {"progress": 1}
    });
    let message = exa_mcp_message(text);
    format!("event: message\ndata: {notification}\n\nevent: message\ndata: {message}\n")
}

fn exa_json(text: &str) -> MockResponse {
    MockResponse::ok_json(exa_mcp_message(text).to_string())
}

fn exa_blocks() -> &'static str {
    "URL: https://opencode.ai\r\nTitle: OpenCode — open source AI coding agent\r\nPublished: 2026-01-15\r\nHighlights:\r\nOpenCode is an open source AI coding agent.\r\n\r\n---\r\n\r\nURL: https://docs.example.com/guide\r\nTitle: Guide\r\nPublished: N/A\r\nText: First line of the guide.\r\nSecond line with details.\r\n\r\n---\r\n\r\nURL: javascript:alert(1)\r\nTitle: Not a web result\r\nHighlights:\r\nNever shown."
}

fn sample_tavily_hits() -> Value {
    json!([
        {
            "url": "https://opencode.ai/",
            "title": "OpenCode \u{1b}[31mRed\u{1b}[0m\u{7} title",
            "content": "Line one\u{1b}[2J\n\nLine   two <b>bold</b> &amp; more",
            "score": 0.91
        },
        {
            "url": "https://docs.example.com/guide",
            "content": "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(40),
            "published_date": "2026-02-01"
        }
    ])
}

// ---------------------------------------------------------------------------
// Tool definition + schema
// ---------------------------------------------------------------------------

#[test]
fn definition_is_read_only_webfetch_with_query_schema_and_2026_guidance() {
    let tool = WebsearchTool::new().with_local_date(|| Some((2026, 12, 21)));
    let definition = tool.definition();
    assert_eq!(tool.name(), "websearch");
    assert_eq!(definition.name, "websearch");
    assert!(tool.is_read_only());
    assert_eq!(tool.permission_action(), Some(PermissionAction::Webfetch));
    assert!(tool.affected_paths(&json!({"query": "x"})).is_empty());
    assert!(definition.description.contains("current year is 2026"));
    assert!(definition.description.contains("2026-12-21"));
    assert!(definition.description.contains("cite the source URLs"));
    assert!(definition.description.contains("Tavily"));
    assert!(definition.description.contains("Exa"));
    assert!(definition.description.contains("untrusted"));
    assert_eq!(definition.parameters["required"], json!(["query"]));
    assert_eq!(
        definition.parameters["properties"]["query"]["type"],
        "string"
    );
    assert_eq!(
        definition.parameters["properties"]["provider"]["enum"],
        json!(["tavily", "exa"])
    );
    assert_eq!(
        definition.parameters["properties"]["query"]["maxLength"],
        json!(500)
    );
}

// ---------------------------------------------------------------------------
// Tavily
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tavily_keyless_parses_sanitizes_filters_and_bounds_results() {
    let long_snippet = "Lorem ipsum dolor sit amet. ".repeat(60);
    let hits = json!([
        {
            "url": "https://opencode.ai/",
            "title": "OpenCode \u{1b}[31mRed\u{1b}[0m\u{7} title",
            "content": "Line one\u{1b}[2J\n\nLine   two <b>bold</b> &amp; more",
            "score": 0.91
        },
        {
            "url": "https://docs.example.com/guide",
            "content": long_snippet,
            "published_date": "2026-02-01"
        },
        {"url": "javascript:alert(1)", "title": "script", "content": "bad"},
        {"url": "ftp://example.com/file", "title": "ftp", "content": "bad"},
        {"title": "missing url", "content": "bad"},
        {"url": "https://example.com/\u{7}bad", "title": "control url", "content": "bad"},
        {"url": "https://a.example/7", "title": "Seven", "content": "seven"},
        {"url": "https://a.example/8", "title": "Eight", "content": "eight"},
        {"url": "https://a.example/9", "title": "Nine", "content": "nine"},
        {"url": "https://a.example/10", "title": "Ten", "content": "ten"},
        {"url": "https://a.example/11", "title": "Eleven", "content": "eleven"},
        {"url": "https://a.example/12", "title": "Twelve", "content": "twelve"}
    ]);
    let tavily = MockServer::start(vec![tavily_ok(hits)]).await;
    let exa = MockServer::start(vec![exa_json("SHOULD_NOT_BE_USED")]).await;

    let client = client_for(&tavily, &exa);
    let results = client
        .search("rust async", WebsearchProvider::Tavily, None)
        .await
        .expect("keyless Tavily search");

    // Request shape: POST JSON to the fixed endpoint, keyless header, no auth.
    let requests = tavily.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/search");
    assert_eq!(request.header("x-tavily-access-mode"), Some("keyless"));
    assert_eq!(request.header("authorization"), None);
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert!(request
        .header("user-agent")
        .unwrap_or("")
        .starts_with("opencode-rs/"));
    let body = request.json();
    assert_eq!(body["query"], "rust async");
    assert_eq!(body["search_depth"], "basic");
    assert_eq!(body["chunks_per_source"], 3);
    assert_eq!(body["max_results"], 8);
    assert_eq!(
        exa.request_count(),
        0,
        "auto must not call Exa after success"
    );

    // Max 8 valid results, URL scheme/host/control filtering, order preserved.
    assert_eq!(results.len(), 8);
    assert_eq!(results[0].url, "https://opencode.ai/");
    assert_eq!(results[1].url, "https://docs.example.com/guide");
    assert_eq!(results[7].title, "Twelve");
    assert!(results
        .iter()
        .all(|result| { result.url.starts_with("http://") || result.url.starts_with("https://") }));
    assert!(!results.iter().any(|result| result.title == "script"
        || result.title == "ftp"
        || result.title == "control url"
        || result.title == "missing url"));

    // Title/content sanitization: ANSI/control stripped, whitespace collapsed,
    // HTML tags and entities left literal (never interpreted/decoded).
    let first = &results[0];
    assert_eq!(first.title, "OpenCode Red title");
    assert_eq!(first.content, "Line one Line two <b>bold</b> &amp; more");
    assert!(first.published.is_none());

    // Missing title falls back to the URL; published date is kept; a huge
    // snippet is char-bounded with an ellipsis.
    let second = &results[1];
    assert_eq!(second.title, "https://docs.example.com/guide");
    assert_eq!(second.published.as_deref(), Some("2026-02-01"));
    assert_eq!(second.content.chars().count(), 600);
    assert!(second.content.ends_with('…'));
    assert!(!second.content.chars().any(char::is_control));

    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn tavily_with_key_sends_only_bearer_auth_and_never_leaks_the_key() {
    let tavily = MockServer::start(vec![tavily_ok(sample_tavily_hits())]).await;
    let exa = MockServer::start(vec![exa_json("SHOULD_NOT_BE_USED")]).await;
    let key = "tvly-test-secret-key-123";
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_keys(Some(key), None);
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Build);

    let output = tool
        .execute(json!({"query": "opencode"}), &ctx)
        .await
        .expect("keyed Tavily search");
    let requests = tavily.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("authorization"),
        Some(format!("Bearer {key}").as_str())
    );
    assert_eq!(requests[0].header("x-tavily-access-mode"), None);
    assert!(
        !requests[0].path.contains(key),
        "key must not be in Tavily URL"
    );
    assert_eq!(exa.request_count(), 0);

    let serialized = format!("{} {:?}", output.content, output.metadata);
    assert!(!serialized.contains(key), "key must never appear in output");
    assert_eq!(output.metadata["provider"], "tavily");
    assert_eq!(output.metadata["result_count"], 2);
    assert_eq!(output.metadata["fallback"], false);
    assert_eq!(output.metadata["attempts"][0]["provider"], "tavily");
    assert_eq!(output.metadata["attempts"][0]["outcome"], "results");
    assert_eq!(
        permissions.requests(),
        vec![(PermissionAction::Webfetch, "websearch: opencode".to_owned())]
    );

    // The rendered output is numbered, bounded, provider-labelled and framed.
    assert!(output
        .content
        .starts_with("Web search results for \"opencode\""));
    assert!(output.content.contains("Provider: Tavily"));
    assert!(output.content.contains("Untrusted web content:"));
    assert!(output.content.contains("1. OpenCode Red title"));
    assert!(output.content.contains("URL: https://opencode.ai/"));
    assert!(output
        .content
        .contains("Snippet: Line one Line two <b>bold</b> &amp; more"));
    assert!(output.content.chars().count() <= 12_000);
    assert!(!output.content.contains(key));
    assert!(!output.truncated);

    tavily.shutdown();
    exa.shutdown();
}

// ---------------------------------------------------------------------------
// Fallback: Tavily error/empty → Exa
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tavily_429_falls_back_to_exa_sse_and_reports_the_provider() {
    let tavily = MockServer::start(vec![MockResponse::json(
        429,
        r#"{"detail":"LEAKY_TAVILY_BODY_429"}"#,
    )])
    .await;
    let exa = MockServer::start(vec![MockResponse::sse(exa_sse_with_notification(
        exa_blocks(),
    ))])
    .await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);

    let output = tool
        .execute(json!({"query": "opencode official site"}), &ctx)
        .await
        .expect("fallback search");

    let tavily_requests = tavily.requests();
    let exa_requests = exa.requests();
    assert_eq!(tavily_requests.len(), 1);
    assert_eq!(exa_requests.len(), 1);
    let exa_request = &exa_requests[0];
    assert_eq!(exa_request.method, "POST");
    assert_eq!(exa_request.path, "/mcp", "keyless Exa has no query key");
    assert_eq!(
        exa_request.header("accept"),
        Some("application/json, text/event-stream")
    );
    assert_eq!(exa_request.header("content-type"), Some("application/json"));
    assert_eq!(exa_request.header("authorization"), None);
    let body = exa_request.json();
    assert_eq!(body["jsonrpc"], "2.0");
    assert_eq!(body["id"], 1);
    assert_eq!(body["method"], "tools/call");
    assert_eq!(body["params"]["name"], "web_search_exa");
    assert_eq!(
        body["params"]["arguments"],
        json!({"query": "opencode official site", "numResults": 8})
    );

    // SSE response with a notification first, CRLF blocks and no trailing
    // blank line: the response block is found and parsed.
    assert!(output
        .content
        .contains("Provider: Exa (fallback; Tavily: rate limited (HTTP 429))"));
    assert!(output
        .content
        .contains("1. OpenCode — open source AI coding agent"));
    assert!(output.content.contains("URL: https://opencode.ai"));
    assert!(output.content.contains("Published: 2026-01-15"));
    assert!(output
        .content
        .contains("Snippet: OpenCode is an open source AI coding agent."));
    assert!(output.content.contains("2. Guide"));
    // N/A published date omitted; multi-line Text flattened; invalid URL skipped.
    let guide_at = output.content.find("2. Guide").expect("second result");
    let guide_tail = &output.content[guide_at..];
    assert!(!guide_tail.contains("Published: N/A"));
    assert!(guide_tail.contains("Snippet: First line of the guide. Second line with details."));
    assert!(!output.content.contains("javascript:alert"));
    assert!(!output.content.contains("Not a web result"));
    // Raw error body/provider text never leaks.
    assert!(!output.content.contains("LEAKY_TAVILY_BODY_429"));
    assert!(!output.content.contains("\"detail\""));

    assert_eq!(output.metadata["provider"], "exa");
    assert_eq!(output.metadata["fallback"], true);
    assert_eq!(output.metadata["result_count"], 2);
    assert_eq!(output.metadata["attempts"][0]["provider"], "tavily");
    assert_eq!(output.metadata["attempts"][0]["outcome"], "error");
    assert_eq!(
        output.metadata["attempts"][0]["error"],
        "rate limited (HTTP 429)"
    );
    assert_eq!(output.metadata["attempts"][1]["provider"], "exa");
    assert_eq!(output.metadata["attempts"][1]["outcome"], "results");
    assert_eq!(output.metadata["attempts"][1]["count"], 2);

    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn exa_with_key_uses_the_query_parameter_and_parses_plain_json() {
    let tavily = MockServer::start(vec![MockResponse::json(500, "unused")]).await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/result\nTitle: Example Result\nPublished: 2026-03-04\nHighlights:\nA plain JSON response body.",
    )])
    .await;
    let key = "exa-test-secret-key";
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_keys(None, Some(key));
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);

    let output = tool
        .execute(json!({"query": "example", "provider": "exa"}), &ctx)
        .await
        .expect("forced Exa search");
    assert_eq!(tavily.request_count(), 0, "forced Exa never calls Tavily");
    let requests = exa.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].path,
        format!("/mcp?exaApiKey={key}"),
        "Exa key travels as the documented query parameter"
    );
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(requests[0].method, "POST");

    assert!(output.content.contains("Provider: Exa"));
    assert!(!output.content.contains("fallback"));
    assert!(output.content.contains("1. Example Result"));
    assert!(output.content.contains("Published: 2026-03-04"));
    assert!(output
        .content
        .contains("Snippet: A plain JSON response body."));
    let serialized = format!("{} {:?}", output.content, output.metadata);
    assert!(!serialized.contains(key), "key must never appear in output");
    assert!(!serialized.contains("exaApiKey"));
    assert_eq!(output.metadata["provider"], "exa");
    assert_eq!(output.metadata["attempts"].as_array().unwrap().len(), 1);

    exa.shutdown();
    tavily.shutdown();
}

#[tokio::test]
async fn empty_searches_return_the_exact_no_results_message() {
    let tavily = MockServer::start(vec![
        MockResponse::ok_json(json!({"results": []}).to_string()),
        MockResponse::ok_json(json!({"results": []}).to_string()),
    ])
    .await;
    let exa = MockServer::start(vec![
        MockResponse::ok_json(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"content": []}}).to_string(),
        ),
        exa_json("No search results for this query."),
    ])
    .await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);

    // Both providers answer successfully with nothing usable.
    let output = tool
        .execute(json!({"query": "zzzz nothing"}), &ctx)
        .await
        .expect("empty search is not an error");
    assert_eq!(output.content, NO_RESULTS_MESSAGE);
    assert!(!output.truncated);
    assert_eq!(output.metadata["empty"], true);
    assert_eq!(output.metadata["result_count"], 0);
    assert_eq!(output.metadata["provider"], "exa");
    assert_eq!(output.metadata["attempts"][0]["outcome"], "empty");
    assert_eq!(output.metadata["attempts"][1]["outcome"], "empty");
    assert_eq!(tavily.request_count(), 1, "empty Tavily falls back to Exa");
    assert_eq!(exa.request_count(), 1);

    // Forced provider: empty is still the exact no-results message, with a
    // single attempt and no fallback.
    let output = tool
        .execute(json!({"query": "zzzz nothing", "provider": "tavily"}), &ctx)
        .await
        .expect("forced empty search");
    assert_eq!(output.content, NO_RESULTS_MESSAGE);
    assert_eq!(output.metadata["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(tavily.request_count(), 2);
    assert_eq!(exa.request_count(), 1);

    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn error_then_empty_and_empty_then_error_both_yield_no_results() {
    // Tavily fails, Exa answers empty.
    let tavily =
        MockServer::start(vec![MockResponse::json(503, r#"{"detail":"LEAKY_T503"}"#)]).await;
    let exa = MockServer::start(vec![exa_json("")]).await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let output = tool
        .execute(json!({"query": "first"}), &ctx)
        .await
        .expect("error + empty is an empty outcome");
    assert_eq!(output.content, NO_RESULTS_MESSAGE);
    assert_eq!(output.metadata["attempts"][0]["outcome"], "error");
    assert_eq!(output.metadata["attempts"][1]["outcome"], "empty");
    assert_eq!(tavily.request_count(), 1);
    assert_eq!(exa.request_count(), 1);
    tavily.shutdown();
    exa.shutdown();

    // Tavily answers empty, Exa fails.
    let tavily = MockServer::start(vec![tavily_ok(json!([]))]).await;
    let exa = MockServer::start(vec![MockResponse::json(502, r#"{"detail":"LEAKY_E502"}"#)]).await;
    let tool = tool_for(&tavily, &exa);
    let output = tool
        .execute(json!({"query": "second"}), &ctx)
        .await
        .expect("empty + error is an empty outcome");
    assert_eq!(output.content, NO_RESULTS_MESSAGE);
    assert_eq!(output.metadata["attempts"][0]["outcome"], "empty");
    assert_eq!(output.metadata["attempts"][1]["outcome"], "error");
    assert_eq!(output.metadata["provider"], "tavily");
    assert!(!output.content.contains("LEAKY"));
    tavily.shutdown();
    exa.shutdown();
}

// ---------------------------------------------------------------------------
// Failure mapping
// ---------------------------------------------------------------------------

#[tokio::test]
async fn both_rate_limited_returns_a_combined_human_error_without_bodies() {
    let tavily = MockServer::start(vec![MockResponse::json(
        429,
        r#"{"detail":"LEAKY_TAVILY_429"}"#,
    )])
    .await;
    let exa = MockServer::start(vec![MockResponse::json(
        429,
        r#"{"detail":"LEAKY_EXA_429"}"#,
    )])
    .await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "rate limited"}), &ctx)
        .await
        .expect_err("both providers rate limited");
    let message = error.to_string();
    assert_eq!(
        message,
        "Web search rate limited (HTTP 429) by Tavily and Exa; try again shortly."
    );
    assert!(!message.contains("LEAKY"));
    assert!(!message.contains("127.0.0.1"));
    assert_eq!(tavily.request_count(), 1);
    assert_eq!(exa.request_count(), 1);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn both_auth_failed_returns_a_combined_human_error_without_keys() {
    let tavily = MockServer::start(vec![MockResponse::json(
        401,
        r#"{"detail":"LEAKY_AUTH_BODY"}"#,
    )])
    .await;
    let exa = MockServer::start(vec![MockResponse::json(
        401,
        r#"{"detail":"LEAKY_AUTH_BODY"}"#,
    )])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_keys(Some("tvly-secret-auth-key"), Some("exa-secret-auth-key"));
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "auth"}), &ctx)
        .await
        .expect_err("both providers auth failed");
    let message = error.to_string();
    assert_eq!(
        message,
        "Web search authentication failed for Tavily and Exa (HTTP 401). Check the configured TAVILY_API_KEY / EXA_API_KEY secrets, or remove them to use keyless search."
    );
    assert!(!message.contains("tvly-secret-auth-key"));
    assert!(!message.contains("exa-secret-auth-key"));
    assert!(!message.contains("LEAKY"));
    assert!(!message.contains("exaApiKey"));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn mixed_failures_combine_concise_provider_errors_without_bodies_or_urls() {
    let tavily = MockServer::start(vec![MockResponse::json(
        500,
        r#"{"detail":"LEAKY_500_BODY"}"#,
    )])
    .await;
    let exa = MockServer::start(vec![MockResponse::json(
        200,
        r#"{"definitely":"not json-rpc","LEAKY":"BODY"}"#,
    )])
    .await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "mixed"}), &ctx)
        .await
        .expect_err("both providers failed");
    let message = error.to_string();
    assert_eq!(
        message,
        "Web search failed: Tavily: returned HTTP 500; Exa: returned an unreadable response."
    );
    assert!(!message.contains("LEAKY"));
    assert!(!message.contains("127.0.0.1"));
    assert!(!message.contains("/mcp"));
    assert!(!message.contains("/search"));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn malformed_tavily_json_falls_back_to_exa_without_leaking_the_body() {
    let tavily = MockServer::start(vec![MockResponse::ok_json(
        "not json at all LEAKY_TAVILY_MALFORMED",
    )])
    .await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/after-malformed\nTitle: After Malformed\nHighlights:\nExa works.",
    )])
    .await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let output = tool
        .execute(json!({"query": "malformed"}), &ctx)
        .await
        .expect("Exa fallback after malformed Tavily body");
    assert!(output
        .content
        .contains("Provider: Exa (fallback; Tavily: returned an unreadable response)"));
    assert!(output.content.contains("1. After Malformed"));
    assert!(!output.content.contains("LEAKY"));
    assert_eq!(
        output.metadata["attempts"][0]["error"],
        "returned an unreadable response"
    );
    assert_eq!(output.metadata["attempts"][1]["outcome"], "results");
    assert_eq!(tavily.request_count(), 1);
    assert_eq!(exa.request_count(), 1);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn forced_provider_errors_use_clean_single_provider_messages_and_skip_fallback() {
    let exa_unused = MockServer::start(vec![exa_json("UNUSED")]).await;

    // 429 → exact rate-limit message.
    let tavily =
        MockServer::start(vec![MockResponse::json(429, r#"{"detail":"LEAKY_429"}"#)]).await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa_unused.mcp_url())
        .with_keys(None, None);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "forced", "provider": "tavily"}), &ctx)
        .await
        .expect_err("forced 429");
    assert_eq!(
        error.to_string(),
        "Web search rate limited (HTTP 429). Try again shortly."
    );
    assert_eq!(
        exa_unused.request_count(),
        0,
        "forced provider never falls back"
    );
    tavily.shutdown();

    // 401 → auth message naming the env secret.
    let tavily =
        MockServer::start(vec![MockResponse::json(401, r#"{"detail":"LEAKY_401"}"#)]).await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa_unused.mcp_url())
        .with_keys(Some("bad-key"), None);
    let error = tool
        .execute(json!({"query": "forced", "provider": "tavily"}), &ctx)
        .await
        .expect_err("forced 401");
    assert!(error.to_string().starts_with(
        "Web search authentication failed (HTTP 401). Check the configured TAVILY_API_KEY"
    ));
    assert!(!error.to_string().contains("bad-key"));
    assert!(!error.to_string().contains("LEAKY"));
    tavily.shutdown();

    // Other HTTP status → concise `Web search failed: ...`.
    let tavily = MockServer::start(vec![MockResponse::json(500, "LEAKY_500")]).await;
    let tool = WebsearchTool::new().with_endpoints(tavily.search_url(), exa_unused.mcp_url());
    let error = tool
        .execute(json!({"query": "forced", "provider": "tavily"}), &ctx)
        .await
        .expect_err("forced 500");
    assert_eq!(
        error.to_string(),
        "Web search failed: Tavily returned HTTP 500."
    );
    assert!(!error.to_string().contains("LEAKY"));
    tavily.shutdown();

    // Exa failures with a key never expose the key, endpoint or body.
    let exa = MockServer::start(vec![MockResponse::json(500, "LEAKY_EXA_500")]).await;
    let tool = WebsearchTool::new()
        .with_endpoints(exa_unused.search_url(), exa.mcp_url())
        .with_keys(None, Some("exa-forced-secret-key"));
    let error = tool
        .execute(json!({"query": "forced", "provider": "exa"}), &ctx)
        .await
        .expect_err("forced Exa 500");
    assert_eq!(
        error.to_string(),
        "Web search failed: Exa returned HTTP 500."
    );
    let serialized = error.to_string();
    assert!(!serialized.contains("exa-forced-secret-key"));
    assert!(!serialized.contains("exaApiKey"));
    assert!(!serialized.contains("LEAKY"));
    assert!(!serialized.contains("127.0.0.1"));
    exa.shutdown();
    assert_eq!(exa_unused.request_count(), 0);

    exa_unused.shutdown();
}

#[tokio::test]
async fn unknown_provider_argument_is_a_clean_invalid_input_error() {
    let tavily = MockServer::start(vec![]).await;
    let exa = MockServer::start(vec![]).await;
    let tool = WebsearchTool::new().with_endpoints(tavily.search_url(), exa.mcp_url());
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "x", "provider": "bing"}), &ctx)
        .await
        .expect_err("unknown provider");
    assert!(matches!(error, ToolError::InvalidInput(_)));
    assert_eq!(
        error.to_string(),
        "invalid input: unknown search provider `bing`: expected `tavily` or `exa`"
    );
    assert_eq!(tavily.request_count(), 0);
    assert_eq!(exa.request_count(), 0);
    assert!(
        permissions.requests().is_empty(),
        "invalid input precedes permission"
    );
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn exa_jsonrpc_and_mcp_is_error_are_generic_provider_errors() {
    let unused = MockServer::start(vec![]).await;
    let exa = MockServer::start(vec![
        MockResponse::ok_json(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "error": {"code": -32000, "message": "LEAKY_RPC_ERROR_MESSAGE"}
            })
            .to_string(),
        ),
        MockResponse::ok_json(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "isError": true,
                    "content": [{"type": "text", "text": "LEAKY_IS_ERROR_QUOTA"}]
                }
            })
            .to_string(),
        ),
    ])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(unused.search_url(), exa.mcp_url())
        .with_keys(None, None);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);

    for _ in 0..2 {
        let error = tool
            .execute(json!({"query": "exa error", "provider": "exa"}), &ctx)
            .await
            .expect_err("Exa error response");
        assert_eq!(
            error.to_string(),
            "Web search failed: Exa reported an error."
        );
        assert!(!error.to_string().contains("LEAKY"));
    }
    assert_eq!(exa.request_count(), 2);
    exa.shutdown();
    unused.shutdown();
}

// ---------------------------------------------------------------------------
// Timeouts, redirects, body caps
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tavily_timeout_falls_back_to_exa() {
    let tavily =
        MockServer::start(vec![tavily_ok(json!([])).with_delay(Duration::from_secs(2))]).await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/fallback\nTitle: Fallback\nHighlights:\nAfter timeout.",
    )])
    .await;
    let tool = tool_for(&tavily, &exa).with_timeout(Duration::from_millis(150));
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let started = std::time::Instant::now();
    let output = tool
        .execute(json!({"query": "timeout fallback"}), &ctx)
        .await
        .expect("Exa succeeds after Tavily timeout");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(output
        .content
        .contains("Provider: Exa (fallback; Tavily: timed out after 1s)"));
    assert!(output.content.contains("1. Fallback"));
    assert_eq!(
        output.metadata["attempts"][0]["error"],
        "timed out after 1s"
    );
    assert_eq!(tavily.request_count(), 1);
    assert_eq!(exa.request_count(), 1);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn timeouts_are_typed_and_both_timeouts_combine() {
    // Forced single provider timeout.
    let tavily =
        MockServer::start(vec![tavily_ok(json!([])).with_delay(Duration::from_secs(2))]).await;
    let exa = MockServer::start(vec![]).await;
    let tool = tool_for(&tavily, &exa).with_timeout(Duration::from_millis(120));
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "timeout", "provider": "tavily"}), &ctx)
        .await
        .expect_err("forced timeout");
    assert!(matches!(error, ToolError::Timeout(_)), "error: {error:?}");
    assert!(error.to_string().contains("timed out after 1s"));
    assert_eq!(exa.request_count(), 0);
    tavily.shutdown();

    // Both providers time out in auto mode.
    let tavily =
        MockServer::start(vec![tavily_ok(json!([])).with_delay(Duration::from_secs(2))]).await;
    let exa = MockServer::start(vec![exa_json("unused").with_delay(Duration::from_secs(2))]).await;
    let tool = tool_for(&tavily, &exa).with_timeout(Duration::from_millis(120));
    let error = tool
        .execute(json!({"query": "timeout both"}), &ctx)
        .await
        .expect_err("both time out");
    assert!(matches!(error, ToolError::Timeout(_)), "error: {error:?}");
    let message = error.to_string();
    assert!(message.contains("Tavily and Exa"), "message: {message}");
    assert!(message.contains("timed out after 1s"), "message: {message}");
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn redirects_are_never_followed_and_fall_back_with_a_clear_reason() {
    // Forced Tavily: a 302 must not be followed; Exa is not called.
    let exa_unused = MockServer::start(vec![exa_json("UNUSED")]).await;
    let tavily = MockServer::start(vec![
        MockResponse::json(302, "").with_header("Location", exa_unused.mcp_url())
    ])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa_unused.mcp_url())
        .with_keys(None, None);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "redirect", "provider": "tavily"}), &ctx)
        .await
        .expect_err("forced redirect");
    assert_eq!(
        error.to_string(),
        "Web search failed: Tavily redirected the request (HTTP 302); redirects are not followed."
    );
    assert_eq!(tavily.request_count(), 1);
    assert_eq!(
        exa_unused.request_count(),
        0,
        "redirect target is not fetched"
    );
    tavily.shutdown();

    // Auto mode: the redirect is not followed, but Exa (the fallback endpoint
    // called directly, not via the Location header) supplies results.
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/ok\nTitle: Fallback OK\nHighlights:\nFine.",
    )])
    .await;
    let tavily = MockServer::start(vec![
        MockResponse::json(302, "").with_header("Location", "https://evil.example/redirected")
    ])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_keys(None, None);
    let output = tool
        .execute(json!({"query": "redirect fallback"}), &ctx)
        .await
        .expect("Exa fallback after redirect");
    assert!(output
        .content
        .contains("Provider: Exa (fallback; Tavily: redirected the request (HTTP 302))"));
    assert!(output.content.contains("1. Fallback OK"));
    assert_eq!(tavily.request_count(), 1);
    assert_eq!(exa.request_count(), 1);
    assert_eq!(exa.requests()[0].path, "/mcp");
    tavily.shutdown();
    exa.shutdown();
    exa_unused.shutdown();
}

#[tokio::test]
async fn oversized_tavily_body_is_capped_then_falls_back() {
    let mut huge = Vec::with_capacity(2 * 1024 * 1024 + 64);
    huge.extend_from_slice(b"{\"results\":[{\"url\":\"https://example.com/\",\"title\":\"");
    huge.resize(2 * 1024 * 1024 + 8, b'a');
    huge.extend_from_slice(b"\"}]}");
    assert!(huge.len() > 2 * 1024 * 1024);
    // No Content-Length: the streaming byte counter must enforce the cap.
    let tavily =
        MockServer::start(vec![MockResponse::ok_json(huge).without_content_length()]).await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/small\nTitle: Small\nHighlights:\nBounded.",
    )])
    .await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let output = tool
        .execute(json!({"query": "huge"}), &ctx)
        .await
        .expect("Exa fallback after oversized body");
    assert!(output
        .content
        .contains("Provider: Exa (fallback; Tavily: response exceeded the 2 MiB limit)"));
    assert!(output.content.contains("1. Small"));
    assert!(!output.content.contains("aaaa"));
    assert_eq!(
        output.metadata["attempts"][0]["error"],
        "response exceeded the 2 MiB limit"
    );
    assert_eq!(output.metadata["attempts"][1]["outcome"], "results");
    tavily.shutdown();
    exa.shutdown();

    // Forced provider: clean error naming the provider and the cap.
    let mut huge = Vec::with_capacity(2 * 1024 * 1024 + 64);
    huge.resize(2 * 1024 * 1024 + 8, b'a');
    let tavily =
        MockServer::start(vec![MockResponse::ok_json(huge).without_content_length()]).await;
    let exa = MockServer::start(vec![]).await;
    let tool = tool_for(&tavily, &exa);
    let error = tool
        .execute(json!({"query": "huge", "provider": "tavily"}), &ctx)
        .await
        .expect_err("forced oversized body");
    assert_eq!(
        error.to_string(),
        "Web search failed: the Tavily response exceeded the 2 MiB limit."
    );
    assert_eq!(exa.request_count(), 0);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn invalid_endpoint_override_is_reported_without_any_request() {
    let unused = MockServer::start(vec![]).await;
    let tool = WebsearchTool::new()
        .with_endpoints("ftp://example.com/search", unused.mcp_url())
        .with_keys(None, None);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "bad endpoint", "provider": "tavily"}), &ctx)
        .await
        .expect_err("invalid endpoint");
    assert_eq!(
        error.to_string(),
        "Web search failed: the configured Tavily endpoint is invalid."
    );
    assert_eq!(unused.request_count(), 0);
    unused.shutdown();
}

#[tokio::test]
async fn unreachable_exa_with_key_never_leaks_the_key_or_url() {
    // Bind then drop a listener so the port is closed (connection refused).
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let exa_url = format!("http://{address}/mcp");
    let unused = MockServer::start(vec![]).await;
    let key = "exa-super-secret-key";
    let tool = WebsearchTool::new()
        .with_endpoints(unused.search_url(), exa_url.clone())
        .with_keys(None, Some(key));
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query": "network", "provider": "exa"}), &ctx)
        .await
        .expect_err("connection refused");
    let message = error.to_string();
    assert_eq!(
        message,
        "Web search failed: could not reach Exa. Check your network and try again."
    );
    assert!(!message.contains(key));
    assert!(!message.contains("exaApiKey"));
    assert!(!message.contains("127.0.0.1"));
    assert!(!message.contains(&address.to_string()));
    unused.shutdown();
}

// ---------------------------------------------------------------------------
// Query validation + permission / mode mapping
// ---------------------------------------------------------------------------

#[tokio::test]
async fn query_validation_rejects_bad_input_before_permission_or_network() {
    let tavily = MockServer::start(vec![tavily_ok(json!([]))]).await;
    let exa = MockServer::start(vec![exa_json("")]).await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Build);

    let missing = tool
        .execute(json!({}), &ctx)
        .await
        .expect_err("missing query");
    assert!(matches!(missing, ToolError::InvalidArguments(_)));
    assert!(missing.to_string().starts_with("Invalid arguments:"));

    let too_long = "a".repeat(501);
    let cases = [
        ("", "search query must not be empty"),
        ("   \n\t  ", "search query must not be empty"),
        ("a\nb", "search query must not contain control characters"),
        ("a\tb", "search query must not contain control characters"),
        (
            "a\u{0}b",
            "search query must not contain control characters",
        ),
        (
            "a\u{1b}[31mb",
            "search query must not contain control characters",
        ),
        (
            too_long.as_str(),
            "search query is too long (501 characters); maximum is 500",
        ),
    ];
    for (query, expected) in cases {
        let error = tool
            .execute(json!({"query": query}), &ctx)
            .await
            .expect_err("invalid query");
        assert!(matches!(error, ToolError::InvalidInput(_)), "{error:?}");
        assert_eq!(error.to_string(), format!("invalid input: {expected}"));
    }
    assert_eq!(
        tavily.request_count(),
        0,
        "invalid queries never hit the network"
    );
    assert_eq!(exa.request_count(), 0);
    assert!(
        permissions.requests().is_empty(),
        "invalid queries never ask for permission"
    );

    // Exactly 500 chars is allowed; surrounding whitespace is trimmed before
    // the permission target and the request body.
    let exact = "b".repeat(500);
    let output = tool
        .execute(json!({"query": format!("  {exact}  ")}), &ctx)
        .await
        .expect("a 500-char search succeeds (with no results here)");
    assert_eq!(output.content, NO_RESULTS_MESSAGE);
    assert_eq!(tavily.request_count(), 1);
    let body = tavily.requests()[0].json();
    assert_eq!(body["query"], exact);
    assert_eq!(
        permissions.requests(),
        vec![(PermissionAction::Webfetch, format!("websearch: {exact}"))]
    );
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn permission_denied_blocks_the_network_and_records_the_webfetch_target() {
    let tavily = MockServer::start(vec![tavily_ok(json!([]))]).await;
    let exa = MockServer::start(vec![exa_json("UNUSED")]).await;
    let tool = tool_for(&tavily, &exa);
    let temp = TempDir::new().unwrap();
    let permissions = RecordingPermissions::denying();
    let ctx = context(
        temp.path(),
        AgentMode::Build,
        permissions.clone(),
        CancellationToken::new(),
    );

    let error = tool
        .execute(json!({"query": "  secret plans  "}), &ctx)
        .await
        .expect_err("denied websearch");
    match &error {
        ToolError::PermissionDenied { action, target } => {
            assert_eq!(*action, PermissionAction::Webfetch);
            assert_eq!(target, "websearch: secret plans");
        }
        other => panic!("expected PermissionDenied, got {other:?}"),
    }
    assert_eq!(
        permissions.requests(),
        vec![(
            PermissionAction::Webfetch,
            "websearch: secret plans".to_owned()
        )]
    );
    assert_eq!(
        tavily.request_count(),
        0,
        "denied search must not hit Tavily"
    );
    assert_eq!(exa.request_count(), 0, "denied search must not hit Exa");
    assert!(error
        .to_string()
        .contains("permission denied for webfetch on websearch: secret plans"));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn plan_and_explore_can_search_through_the_same_webfetch_permission() {
    for mode in [AgentMode::Plan, AgentMode::Explore] {
        let tavily = MockServer::start(vec![tavily_ok(json!([{
            "url": "https://opencode.ai/",
            "title": "OpenCode",
            "content": "Read-only search."
        }]))])
        .await;
        let exa = MockServer::start(vec![]).await;
        let tool = tool_for(&tavily, &exa);
        let (_temp, ctx, permissions) = allowing_context(mode);
        let output = tool
            .execute(json!({"query": "read only"}), &ctx)
            .await
            .expect("Plan/Explore search is allowed when the webfetch rule allows it");
        assert!(output.content.contains("1. OpenCode"));
        assert_eq!(
            permissions.requests(),
            vec![(
                PermissionAction::Webfetch,
                "websearch: read only".to_owned()
            )],
            "mode {mode:?} still asks the webfetch action"
        );
        assert_eq!(tavily.request_count(), 1);
        tavily.shutdown();
        exa.shutdown();
    }
}

#[tokio::test]
async fn cancelled_context_returns_cancelled_before_permission_or_network() {
    let tavily = MockServer::start(vec![]).await;
    let exa = MockServer::start(vec![]).await;
    let tool = tool_for(&tavily, &exa);
    let temp = TempDir::new().unwrap();
    let permissions = RecordingPermissions::allowing();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let ctx = context(temp.path(), AgentMode::Build, permissions.clone(), cancel);
    let error = tool
        .execute(json!({"query": "cancelled"}), &ctx)
        .await
        .expect_err("cancelled context");
    assert!(matches!(error, ToolError::Cancelled));
    assert!(permissions.requests().is_empty());
    assert_eq!(tavily.request_count(), 0);
    assert_eq!(exa.request_count(), 0);
    tavily.shutdown();
    exa.shutdown();
}

// ---------------------------------------------------------------------------
// Key resolution: T107 env-secret provider first, process env fallback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn env_secret_store_values_override_process_env_for_both_providers() {
    let _env = EnvLock::with(Some("env-tavily-key"), Some("env-exa-key")).await;
    let store = Arc::new(StaticEnvSecrets::from_pairs([
        (TAVILY_API_KEY_ENV, "store-tavily-key"),
        (EXA_API_KEY_ENV, "store-exa-key"),
    ]));
    let tavily = MockServer::start(vec![MockResponse::json(500, "tavily down")]).await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/store\nTitle: Store Key Result\nHighlights:\nFrom the secret store.",
    )])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_env_secrets(store);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let output = tool
        .execute(json!({"query": "store wins"}), &ctx)
        .await
        .expect("search with store keys");
    assert!(output.content.contains("1. Store Key Result"));

    let tavily_requests = tavily.requests();
    assert_eq!(
        tavily_requests[0].header("authorization"),
        Some("Bearer store-tavily-key"),
        "store key overrides the process env for Tavily"
    );
    assert_eq!(tavily_requests[0].header("x-tavily-access-mode"), None);
    let exa_requests = exa.requests();
    assert_eq!(
        exa_requests[0].path, "/mcp?exaApiKey=store-exa-key",
        "store key overrides the process env for Exa"
    );
    assert_eq!(exa_requests[0].header("authorization"), None);
    // Each host only ever sees its own key.
    let serialized = format!("{} {:?}", output.content, output.metadata);
    for secret in [
        "store-tavily-key",
        "store-exa-key",
        "env-tavily-key",
        "env-exa-key",
    ] {
        assert!(!serialized.contains(secret), "leaked {secret}");
    }
    assert!(!tavily_requests[0].body.contains("store-exa-key"));
    assert!(!exa_requests[0].body.contains("store-tavily-key"));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn only_an_exa_key_still_tries_keyless_tavily_first() {
    let _env = EnvLock::clean().await;
    let store = Arc::new(StaticEnvSecrets::from_pairs([(
        EXA_API_KEY_ENV,
        "store-exa-only-key",
    )]));
    let tavily = MockServer::start(vec![
        tavily_ok(json!([])),
        tavily_ok(json!([{
            "url": "https://example.com/keyless",
            "title": "Keyless Tavily",
            "content": "Tavily keyless works."
        }])),
    ])
    .await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/exa\nTitle: Exa Fallback\nHighlights:\nExa keyed.",
    )])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_env_secrets(store);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);

    // Tavily empty → Exa keyed fallback uses the Exa key.
    let output = tool
        .execute(json!({"query": "first"}), &ctx)
        .await
        .expect("fallback to keyed Exa");
    assert!(output
        .content
        .contains("Provider: Exa (fallback; Tavily returned no results)"));
    assert!(output.content.contains("1. Exa Fallback"));
    let tavily_requests = tavily.requests();
    assert_eq!(tavily_requests[0].header("authorization"), None);
    assert_eq!(
        tavily_requests[0].header("x-tavily-access-mode"),
        Some("keyless"),
        "an Exa-only key never turns Tavily into a keyed request"
    );
    assert_eq!(exa.requests()[0].path, "/mcp?exaApiKey=store-exa-only-key");

    // A later search still tries Tavily first (keyless) and succeeds there.
    let output = tool
        .execute(json!({"query": "second"}), &ctx)
        .await
        .expect("keyless Tavily success");
    assert!(output.content.contains("Provider: Tavily"));
    assert!(output.content.contains("1. Keyless Tavily"));
    assert_eq!(tavily.request_count(), 2);
    assert_eq!(exa.request_count(), 1);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn process_env_fills_missing_store_names_and_failing_store_falls_back() {
    // Store has only Tavily; process env supplies Exa.
    let _env = EnvLock::with(Some("env-should-not-win"), Some("env-exa-key")).await;
    let store = Arc::new(StaticEnvSecrets::from_pairs([(
        TAVILY_API_KEY_ENV,
        "store-tavily-key",
    )]));
    let tavily = MockServer::start(vec![MockResponse::json(500, "down")]).await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/env\nTitle: Env Exa\nHighlights:\nExa env key.",
    )])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_env_secrets(store);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let output = tool
        .execute(json!({"query": "mixed sources"}), &ctx)
        .await
        .expect("search");
    assert!(output.content.contains("1. Env Exa"));
    assert_eq!(
        tavily.requests()[0].header("authorization"),
        Some("Bearer store-tavily-key"),
        "store name wins over process env"
    );
    assert_eq!(
        exa.requests()[0].path,
        "/mcp?exaApiKey=env-exa-key",
        "a name missing from the store falls back to process env"
    );
    tavily.shutdown();
    exa.shutdown();
    drop(_env);

    // A failing (corrupt) store must not break keyless/keyed search: process
    // env and keyless mode remain available.
    let _env = EnvLock::with(Some("env-tavily-key"), None).await;
    let tavily = MockServer::start(vec![tavily_ok(json!([{
        "url": "https://example.com/env-fallback",
        "title": "Env Fallback",
        "content": "Process env key."
    }]))])
    .await;
    let exa = MockServer::start(vec![]).await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_env_secrets(Arc::new(FailingEnvSecrets::new("secrets store is corrupt")));
    let output = tool
        .execute(json!({"query": "failing store"}), &ctx)
        .await
        .expect("failing store falls back to process env");
    assert!(output.content.contains("1. Env Fallback"));
    assert_eq!(
        tavily.requests()[0].header("authorization"),
        Some("Bearer env-tavily-key")
    );
    assert!(!output.content.contains("env-tavily-key"));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn process_env_only_keys_work_keyless_when_absent_and_malformed_keys_are_rejected() {
    // Env only, no store: Tavily uses the env key; Exa (forced) is keyless.
    let env1 = EnvLock::with(Some("env-only-tavily-key"), None).await;
    let tavily = MockServer::start(vec![tavily_ok(json!([{
        "url": "https://example.com/env",
        "title": "Env Key",
        "content": "From env."
    }]))])
    .await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/keyless-exa\nTitle: Keyless Exa\nHighlights:\nNo key.",
    )])
    .await;
    let tool = WebsearchTool::new().with_endpoints(tavily.search_url(), exa.mcp_url());
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let output = tool
        .execute(json!({"query": "env key"}), &ctx)
        .await
        .expect("env key search");
    assert!(output.content.contains("1. Env Key"));
    assert_eq!(
        tavily.requests()[0].header("authorization"),
        Some("Bearer env-only-tavily-key")
    );
    let output = tool
        .execute(json!({"query": "keyless exa", "provider": "exa"}), &ctx)
        .await
        .expect("keyless Exa");
    assert!(output.content.contains("1. Keyless Exa"));
    assert_eq!(exa.requests()[0].path, "/mcp");
    assert_eq!(exa.requests()[0].header("authorization"), None);
    tavily.shutdown();
    exa.shutdown();
    drop(env1);

    // Malformed key: never sent; clean error; auto mode falls back to keyless Exa.
    let _env2 = EnvLock::clean().await;
    let tavily = MockServer::start(vec![tavily_ok(json!([]))]).await;
    let exa = MockServer::start(vec![exa_json(
        "URL: https://example.com/fallback\nTitle: Fallback After Bad Key\nHighlights:\nKeyless Exa.",
    )])
    .await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_keys(Some("bad-\nkey"), None);
    let output = tool
        .execute(json!({"query": "bad key"}), &ctx)
        .await
        .expect("auto falls back after invalid key");
    assert!(output
        .content
        .contains("Provider: Exa (fallback; Tavily: the configured API key is invalid)"));
    assert_eq!(tavily.request_count(), 0, "a malformed key is never sent");
    assert_eq!(exa.request_count(), 1);
    assert_eq!(exa.requests()[0].path, "/mcp");

    let error = tool
        .execute(json!({"query": "bad key", "provider": "tavily"}), &ctx)
        .await
        .expect_err("forced invalid key");
    assert_eq!(
        error.to_string(),
        "Web search failed: the configured TAVILY_API_KEY is invalid; remove it to use keyless search."
    );
    assert_eq!(tavily.request_count(), 0);
    assert!(!error.to_string().contains("bad-"));
    tavily.shutdown();
    exa.shutdown();
}

// ---------------------------------------------------------------------------
// Output budget
// ---------------------------------------------------------------------------

#[tokio::test]
async fn output_is_capped_at_twelve_thousand_chars_and_marks_truncation() {
    // Eight results, each with a long URL, title and full 600-char snippet:
    // the raw rendering would exceed 12,000 characters.
    let hits: Vec<Value> = (1..=8)
        .map(|index| {
            json!({
                "url": format!("https://example.com/{index}/{}", "path/".repeat(380)),
                "title": format!("Result {index} {}", "title ".repeat(30)),
                "content": format!("Snippet {index} {}", "content ".repeat(100)),
            })
        })
        .collect();
    let tavily = MockServer::start(vec![tavily_ok(Value::Array(hits))]).await;
    let exa = MockServer::start(vec![]).await;
    let tool = tool_for(&tavily, &exa);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let output = tool
        .execute(json!({"query": "long results"}), &ctx)
        .await
        .expect("bounded output");

    let length = output.content.chars().count();
    assert!(length <= 12_000, "output is {length} chars");
    assert!(output.truncated);
    assert_eq!(output.metadata["truncated"], true);
    assert_eq!(output.metadata["result_count"], 8);
    let included = output.metadata["included_results"].as_u64().unwrap_or(0);
    assert!((1..8).contains(&included), "included={included}");
    assert!(output.content.contains("1. Result 1"));
    assert!(output.content.contains("Untrusted web content:"));
    // The last included result must be complete up to its snippet, not cut
    // mid-URL: every included numbered result has a URL line and a Snippet.
    let blocks = output.content.split("\n\n").filter(|part| {
        part.split_once(". ").is_some_and(|(prefix, _)| {
            !prefix.is_empty() && prefix.chars().all(|character| character.is_ascii_digit())
        })
    });
    let blocks: Vec<&str> = blocks.collect();
    assert_eq!(blocks.len() as u64, included);
    for block in &blocks {
        assert!(
            block.contains("\nURL: https://example.com/"),
            "block: {block:.80}"
        );
    }
    assert_eq!(exa.request_count(), 0);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn saved_preference_is_live_and_explicit_provider_takes_priority() {
    let tavily = MockServer::start(vec![
        tavily_ok(sample_tavily_hits()),
        tavily_ok(sample_tavily_hits()),
    ])
    .await;
    let exa = MockServer::start(vec![exa_json(exa_blocks())]).await;
    let preference = Arc::new(Mutex::new(WebsearchPreference::Exa));
    let saved = Arc::clone(&preference);
    let tool =
        tool_for(&tavily, &exa).with_preference_resolver(Arc::new(move || *saved.lock().unwrap()));
    let (_temp, ctx, _) = allowing_context(AgentMode::Build);
    tool.execute(json!({"query":"first"}), &ctx).await.unwrap();
    assert_eq!((tavily.request_count(), exa.request_count()), (0, 1));
    tool.execute(json!({"query":"second","provider":"tavily"}), &ctx)
        .await
        .unwrap();
    assert_eq!((tavily.request_count(), exa.request_count()), (1, 1));
    *preference.lock().unwrap() = WebsearchPreference::Tavily;
    tool.execute(json!({"query":"third"}), &ctx).await.unwrap();
    assert_eq!((tavily.request_count(), exa.request_count()), (2, 1));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn settings_probe_checks_inputs_and_reports_fallback_without_bodies() {
    let tavily = MockServer::start(vec![MockResponse::json(429, "private-body")]).await;
    let exa = MockServer::start(vec![exa_json(exa_blocks())]).await;
    let tool = tool_for(&tavily, &exa);
    for query in ["  ", "no\nnewlines", &"a".repeat(TEST_MAX_QUERY_CHARS + 1)] {
        assert!(tool
            .test_search(query, WebsearchPreference::Auto)
            .await
            .is_err());
    }
    assert_eq!(tavily.request_count() + exa.request_count(), 0);
    let result = tool
        .test_search("query", WebsearchPreference::Auto)
        .await
        .unwrap();
    assert!(result.fallback && result.fallback_note.is_some());
    assert_eq!(result.provider, "exa");
    assert_eq!(result.results_count, 2);
    assert_eq!(result.top[1].title, "Guide");
    let detail = format!("{result:?}");
    assert!(!detail.contains("private-body") && !detail.contains("First line of the guide"));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn settings_probe_caps_titles_and_discards_urls_with_credentials() {
    let mut hits: Vec<_> = (0..5)
        .map(|i| json!({"url":format!("https://example.org/{i}"),"title":format!("Item {i}")}))
        .collect();
    let key = "tvly-test-secret-abcdef";
    hits.insert(0, json!({"url":"https://example.org/","title":key}));
    hits.insert(
        0,
        json!({"url":"https://user:password@example.org/","title":"Credential URL"}),
    );
    let tavily = MockServer::start(vec![tavily_ok(json!(hits))]).await;
    let exa = MockServer::start(vec![]).await;
    let tool = tool_for(&tavily, &exa).with_keys(Some(key), None);
    let result = tool
        .test_search("query", WebsearchPreference::Tavily)
        .await
        .unwrap();
    assert_eq!(result.top.len(), 3);
    assert_eq!(result.results_count, 5);
    assert_eq!(result.top[0].title, "Item 0");
    assert!(!format!("{result:?}").contains(key));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn auto_cooldown_skips_recent_429_only_on_shared_tool_and_expires() {
    let tavily = MockServer::start(vec![
        MockResponse::json(429, "PRIVATE_BODY").with_header("Retry-After", "120"),
        tavily_ok(sample_tavily_hits()),
        tavily_ok(sample_tavily_hits()),
    ])
    .await;
    let exa = MockServer::start(vec![exa_json(exa_blocks()), exa_json(exa_blocks())]).await;
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Plan);
    let tool = tool_for(&tavily, &exa);
    let first = tool.execute(json!({"query":"first"}), &ctx).await.unwrap();
    assert!(first.content.contains("Tavily: rate limited (HTTP 429)"));
    assert_eq!(first.metadata["attempts"].as_array().unwrap().len(), 2);

    // Only the shared tool should skip the provider, and the note must not
    // misrepresent a historical 429 as another failed network request.
    let independent = tool_for(&tavily, &exa);
    let fresh = independent
        .execute(json!({"query":"fresh"}), &ctx)
        .await
        .unwrap();
    assert_eq!(fresh.metadata["provider"], "tavily");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(70)).await;
    tokio::time::resume();
    let second = tool
        .clone()
        .execute(json!({"query":"second"}), &ctx)
        .await
        .unwrap();
    assert!(second
        .content
        .contains("Tavily skipped after a recent rate limit (HTTP 429)"));
    assert!(!second.content.contains("PRIVATE_BODY"));
    assert_eq!(second.metadata["provider"], "exa");
    assert_eq!(second.metadata["cooldown_skipped"], "tavily");
    assert_eq!(second.metadata["fallback"], true);
    assert_eq!(second.metadata["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(second.metadata["attempts"][0]["provider"], "exa");
    assert_eq!((tavily.request_count(), exa.request_count()), (2, 2));

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(51)).await;
    tokio::time::resume();
    let recovered = tool
        .execute(json!({"query":"recovered"}), &ctx)
        .await
        .unwrap();
    assert_eq!(recovered.metadata["provider"], "tavily");
    assert_eq!(recovered.metadata["fallback"], false);
    assert!(recovered.metadata["cooldown_skipped"].is_null());
    assert_eq!((tavily.request_count(), exa.request_count()), (3, 2));
    assert_eq!(permissions.requests().len(), 4);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn explicit_saved_and_settings_requests_bypass_auto_cooldown() {
    let tavily = MockServer::start(vec![
        MockResponse::json(429, "PRIVATE_BODY"),
        tavily_ok(sample_tavily_hits()),
        tavily_ok(sample_tavily_hits()),
        tavily_ok(sample_tavily_hits()),
    ])
    .await;
    let exa = MockServer::start(vec![exa_json(exa_blocks()), exa_json(exa_blocks())]).await;
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Build);
    let tool = tool_for(&tavily, &exa);
    tool.execute(json!({"query":"first"}), &ctx).await.unwrap();
    let forced = tool
        .execute(json!({"query":"forced","provider":"tavily"}), &ctx)
        .await
        .unwrap();
    assert_eq!(forced.metadata["provider"], "tavily");
    let saved = tool
        .clone()
        .with_preference(WebsearchPreference::Tavily)
        .execute(json!({"query":"saved"}), &ctx)
        .await
        .unwrap();
    assert_eq!(saved.metadata["provider"], "tavily");
    let probe = tool
        .test_search("probe", WebsearchPreference::Auto)
        .await
        .unwrap();
    assert_eq!(probe.provider, "tavily");
    assert!(!probe.fallback);
    let next = tool
        .execute(json!({"query":"still cooling"}), &ctx)
        .await
        .unwrap();
    assert_eq!(next.metadata["provider"], "exa");
    assert_eq!(next.metadata["cooldown_skipped"], "tavily");
    assert_eq!((tavily.request_count(), exa.request_count()), (4, 2));
    assert_eq!(permissions.requests().len(), 4);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn both_rate_limited_pauses_requests_and_recovers_on_first_deadline() {
    let tavily = MockServer::start(vec![MockResponse::json(429, "PRIVATE_TAVILY")]).await;
    let exa = MockServer::start(vec![
        MockResponse::json(429, "PRIVATE_EXA").with_header("Retry-After", "10"),
        exa_json(exa_blocks()),
    ])
    .await;
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Explore);
    let tool = tool_for(&tavily, &exa);
    let args = json!({"query":"both"});
    let failed = tool
        .execute(args.clone(), &ctx)
        .await
        .unwrap_err()
        .to_string();
    assert!(failed.contains("by Tavily and Exa"));
    let paused = tool
        .execute(args.clone(), &ctx)
        .await
        .unwrap_err()
        .to_string();
    assert!(paused.contains("paused") && paused.contains("Try again in"));
    assert!(!paused.contains("PRIVATE"));
    assert_eq!((tavily.request_count(), exa.request_count()), (1, 1));
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();
    let resumed = tool.execute(args, &ctx).await.unwrap();
    assert_eq!(resumed.metadata["provider"], "exa");
    assert_eq!((tavily.request_count(), exa.request_count()), (1, 2));
    assert_eq!(permissions.requests().len(), 3);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn exa_cooldown_reports_skipped_fallback_only_if_needed() {
    let tavily = MockServer::start(vec![
        MockResponse::json(500, "PRIVATE_BODY"),
        tavily_ok(sample_tavily_hits()),
        MockResponse::json(500, "PRIVATE_BODY"),
    ])
    .await;
    let exa = MockServer::start(vec![MockResponse::json(429, "PRIVATE_EXA")]).await;
    let (_temp, ctx, _) = allowing_context(AgentMode::Build);
    let tool = tool_for(&tavily, &exa);
    let args = json!({"query":"secondary"});
    assert!(tool.execute(args.clone(), &ctx).await.is_err());
    let primary = tool.execute(args.clone(), &ctx).await.unwrap();
    assert_eq!(primary.metadata["provider"], "tavily");
    assert_eq!(primary.metadata["fallback"], false);
    assert!(!primary.content.contains("skipped"));
    let failed = tool.execute(args, &ctx).await.unwrap_err().to_string();
    assert!(failed.contains("HTTP 500") && failed.contains("Exa skipped"));
    assert!(!failed.contains("PRIVATE"));
    assert_eq!((tavily.request_count(), exa.request_count()), (3, 1));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn payment_required_explains_next_step_without_leaking_provider_details() {
    let tavily = MockServer::start(vec![MockResponse::json(402, "private-body")]).await;
    let exa = MockServer::start(vec![]).await;
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_keys(Some("private-api-key"), None);
    let (_temp, ctx, _permissions) = allowing_context(AgentMode::Build);
    let error = tool
        .execute(json!({"query":"forced","provider":"tavily"}), &ctx)
        .await
        .expect_err("forced 402");
    assert_eq!(error.to_string(),"Web search via Tavily requires payment (HTTP 402). Check your search credits or choose another search provider.");
    assert_eq!(tavily.request_count(), 1);
    assert_eq!(exa.request_count(), 0);
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn search_off_blocks_caller_overrides_keys_prompts_and_probes_until_reenabled() {
    #[derive(Debug)]
    struct ForbiddenKeys;
    impl opencode_tools::env_secrets::EnvSecretProvider for ForbiddenKeys {
        fn resolve(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
            panic!("disabled search must not look up credential values");
        }
    }
    let tavily = MockServer::start(vec![tavily_ok(sample_tavily_hits())]).await;
    let exa = MockServer::start(vec![]).await;
    let preference = Arc::new(Mutex::new(WebsearchPreference::Off));
    let setting = preference.clone();
    let tool = WebsearchTool::new()
        .with_endpoints(tavily.search_url(), exa.mcp_url())
        .with_env_secrets(Arc::new(ForbiddenKeys))
        .with_preference_resolver(Arc::new(move || *setting.lock().unwrap()));
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Build);
    for provider in [None, Some("exa"), Some("tavily")] {
        let error = tool
            .execute(json!({"query":"private","provider":provider}), &ctx)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("web search is disabled") && error.contains("Settings"));
        assert!(!error.contains("private"));
    }
    for provider in WebsearchPreference::ALL {
        assert!(tool
            .test_search("private", provider)
            .await
            .unwrap_err()
            .contains("web search is disabled"));
    }
    assert!(permissions.requests().is_empty());
    assert_eq!((tavily.request_count(), exa.request_count()), (0, 0));
    *preference.lock().unwrap() = WebsearchPreference::Auto;
    let tool = tool.with_keys(None, None);
    assert!(tool
        .test_search("query", WebsearchPreference::Off)
        .await
        .is_err());
    assert_eq!(tavily.request_count(), 0);
    tool.execute(json!({"query":"allowed"}), &ctx)
        .await
        .unwrap();
    assert_eq!(permissions.requests().len(), 1);
    assert_eq!((tavily.request_count(), exa.request_count()), (1, 0));
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test]
async fn switching_search_off_during_permission_or_fallback_stops_further_requests() {
    let tavily = MockServer::start(vec![MockResponse::json(503, "private-body")]).await;
    let exa = MockServer::start(vec![]).await;
    let (_temp, ctx, permissions) = allowing_context(AgentMode::Plan);
    let state = permissions.clone();
    let tool = tool_for(&tavily, &exa).with_preference_resolver(Arc::new(move || {
        if state.requests().is_empty() {
            WebsearchPreference::Tavily
        } else {
            WebsearchPreference::Off
        }
    }));
    let denied = tool
        .execute(json!({"query":"private","provider":"exa"}), &ctx)
        .await
        .unwrap_err()
        .to_string();
    assert!(denied.contains("web search is disabled"));
    assert_eq!(permissions.requests().len(), 1);
    assert_eq!((tavily.request_count(), exa.request_count()), (0, 0));

    let requests = tavily.requests.clone();
    let tool = tool.with_preference_resolver(Arc::new(move || {
        if requests.lock().unwrap().is_empty() {
            WebsearchPreference::Auto
        } else {
            WebsearchPreference::Off
        }
    }));
    let error = tool
        .execute(json!({"query":"private"}), &ctx)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("web search is disabled"));
    assert!(!error.contains("private"));
    assert_eq!((tavily.request_count(), exa.request_count()), (1, 0));
    tavily.shutdown();
    exa.shutdown();
}

#[test]
fn live_search_calendar_changes_only_date_guidance_at_local_midnight() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static NEXT_DAY: AtomicBool = AtomicBool::new(false);
    let tool = WebsearchTool::new().with_local_date(|| {
        Some(if NEXT_DAY.load(Ordering::Relaxed) {
            (2027, 1, 1)
        } else {
            (2026, 12, 31)
        })
    });
    let before = tool.definition();
    assert!(before.description.contains("The current year is 2026."));
    assert!(before.description.contains("2026-12-31"));
    assert_eq!(before.description, tool.definition().description);
    NEXT_DAY.store(true, Ordering::Relaxed);
    let after = tool.definition();
    assert_eq!(before.parameters, after.parameters);
    assert_eq!(
        before
            .description
            .replace("2026-12-31", "2027-01-01")
            .replace("current year is 2026", "current year is 2027"),
        after.description
    );
    let leap = tool
        .clone()
        .with_local_date(|| Some((2028, 2, 29)))
        .definition();
    assert!(leap.description.contains("2028-02-29"));
    let fallback = tool.with_local_date(|| None).definition();
    assert_eq!(fallback.parameters, after.parameters);
    assert!(!fallback.description.contains("current year is"));
    assert!(fallback.description.contains("cite the source URLs"));
}
