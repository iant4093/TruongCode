//! Deterministic, offline integration tests for the MCP client and tool bridge (T2.F2).
//!
//! Stdio tests re-exec this same test binary (`current_exe`) as a mock JSON-RPC MCP server: the
//! `stdio_mock_server_entrypoint` test below becomes the child server when the
//! `OPENCODE_MCP_TEST_MODE` environment variable is present. Streamable HTTP tests run a local
//! `tokio::net::TcpListener` mock that validates protocol headers and can answer with JSON or SSE.
//! Nothing here touches the network beyond `127.0.0.1`.

use std::collections::BTreeSet;
use std::io::{BufRead as _, Write as _};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::event::EventBus;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    PermissionAction, PermissionDecision, PermissionError, PermissionRequest, PermissionRequester,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_integrations::mcp::{
    namespaced_tool_name, sanitize_server_name, sanitize_tool_name, McpError, McpManager,
    McpServerConfig, McpServerOutcome, McpTransport, DEFAULT_STARTUP_TIMEOUT,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const MOCK_ENTRY_TEST: &str = "stdio_mock_server_entrypoint";
const MOCK_MODE_ENV: &str = "OPENCODE_MCP_TEST_MODE";
const MOCK_LABEL_ENV: &str = "OPENCODE_MCP_TEST_LABEL";
const MOCK_ECHO_ENV: &str = "OPENCODE_MCP_TEST_ECHO";
/// Like a provider key (`*_API_KEY`): must be scrubbed from stdio children unless the
/// trusted server config explicitly sets it.
const MOCK_SCRUB_ENV: &str = "TRUONGCODE_MCP_TEST_ONLY_API_KEY";
const MOCK_LIFELINE_ENV: &str = "OPENCODE_MCP_TEST_LIFELINE";

const EXPECTED_MIXED: &str = concat!(
    "first line\n",
    "second line\n",
    "[image: image/png, 8 base64 chars]\n",
    "[resource: file:///tmp/demo.txt]\nresource body\n",
    "[resource: file:///tmp/blob.bin, application/octet-stream, 8 base64 chars]\n",
    "[resource link: file:///tmp/link.md (link docs)]",
);

const SMALL_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Mock stdio MCP server (runs inside a re-executed copy of this test binary)
// ---------------------------------------------------------------------------

/// Entry point for the mock stdio server.
///
/// When `OPENCODE_MCP_TEST_MODE` is set this function takes over the process, speaks
/// newline-delimited JSON-RPC on stdin/stdout and exits; otherwise it is a no-op passing test.
#[test]
fn stdio_mock_server_entrypoint() {
    let Ok(mode) = std::env::var(MOCK_MODE_ENV) else {
        return;
    };
    run_mock_stdio_server(&mode);
    std::process::exit(0);
}

fn run_mock_stdio_server(mode: &str) {
    let label = std::env::var(MOCK_LABEL_ENV).unwrap_or_else(|_| "mock".to_owned());
    // Holding this TCP connection open proves the child process is alive; the OS closes it when
    // the process exits (including SIGKILL), which the parent test uses as a cross-platform
    // liveness probe.
    let lifeline = std::env::var(MOCK_LIFELINE_ENV)
        .ok()
        .and_then(|address| std::net::TcpStream::connect(address).ok());

    if mode == "crash" {
        std::process::exit(1);
    }
    if mode == "slow_init" {
        loop {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    if mode == "stderr_flood" {
        // Far more than a typical pipe buffer: without the parent's stderr drain task this would
        // block forever before the server ever reads stdin.
        for index in 0..2048 {
            eprintln!("mock stderr flood {index}: {}", "x".repeat(200));
        }
    }

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        // Notifications (`notifications/initialized`) have no `id` and need no response.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let response = match method {
            "initialize" => rpc_result(
                &id,
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mock-stdio", "version": "0.1.0" },
                }),
            ),
            "tools/list" => mock_tools_list_response(&id, mode, &params),
            "tools/call" => mock_tools_call_response(&id, &params, &label),
            other => rpc_error(&id, -32601, &format!("unknown method: {other}")),
        };
        let _ = writeln!(out, "{response}");
        let _ = out.flush();
    }
    drop(lifeline);
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn text_result(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": false })
}

fn error_result(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": true })
}

fn mixed_content() -> Value {
    json!({
        "content": [
            { "type": "text", "text": "first line" },
            { "type": "text", "text": "second line" },
            { "type": "image", "mimeType": "image/png", "data": "QUJDRA==" },
            {
                "type": "resource",
                "resource": {
                    "uri": "file:///tmp/demo.txt",
                    "mimeType": "text/plain",
                    "text": "resource body",
                },
            },
            {
                "type": "resource",
                "resource": {
                    "uri": "file:///tmp/blob.bin",
                    "mimeType": "application/octet-stream",
                    "blob": "QUJDRA==",
                },
            },
            {
                "type": "resource_link",
                "uri": "file:///tmp/link.md",
                "name": "link docs",
                "mimeType": "text/markdown",
            },
        ],
        "isError": false,
    })
}

fn mock_tools(mode: &str) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "echo",
            "description": "Echo text back.",
            "inputSchema": {
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"],
            },
        }),
        json!({
            "name": "fail",
            "description": "Return an isError result.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "mixed",
            "description": "Return mixed content items.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "whereami",
            "description": "Report cwd and a test environment variable.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "rpc_error",
            "description": "Return a JSON-RPC error.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "slow",
            "description": "Sleep for the requested number of milliseconds.",
            "inputSchema": {
                "type": "object",
                "properties": { "ms": { "type": "integer" } },
            },
        }),
        json!({
            "name": "Upper-Case.Tool",
            "description": "A tool whose name needs sanitization.",
            "inputSchema": {
                "type": "object",
                "properties": { "value": { "type": "string" } },
            },
        }),
    ];
    if mode == "dupe" {
        tools.push(json!({
            "name": "Dup-Tool",
            "description": "First of two tools whose sanitized names collide.",
            "inputSchema": { "type": "object", "properties": {} },
        }));
        tools.push(json!({
            "name": "dup_tool",
            "description": "Second of two tools whose sanitized names collide.",
            "inputSchema": { "type": "object", "properties": {} },
        }));
    }
    tools
}

fn mock_tools_list_response(id: &Value, mode: &str, params: &Value) -> Value {
    if mode == "paged" {
        let normal = mock_tools("normal");
        return match params.get("cursor").and_then(Value::as_str) {
            None => rpc_result(
                id,
                json!({
                    "tools": [normal[0].clone(), normal[1].clone()],
                    "nextCursor": "page-2",
                }),
            ),
            Some("page-2") => rpc_result(
                id,
                json!({ "tools": [normal[2].clone(), normal[6].clone()] }),
            ),
            Some(other) => rpc_error(id, -32602, &format!("unknown cursor: {other}")),
        };
    }
    rpc_result(id, json!({ "tools": mock_tools(mode) }))
}

fn mock_tools_call_response(id: &Value, params: &Value, label: &str) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    match name {
        "echo" => {
            let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
            rpc_result(id, text_result(format!("echo[{label}]: {text}")))
        }
        "fail" => rpc_result(id, error_result(format!("boom from {label}"))),
        "mixed" => rpc_result(id, mixed_content()),
        "whereami" => {
            let cwd = std::env::current_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "<unknown>".to_owned());
            let echo = std::env::var(MOCK_ECHO_ENV).unwrap_or_else(|_| "unset".to_owned());
            let api_key = std::env::var(MOCK_SCRUB_ENV).unwrap_or_else(|_| "unset".to_owned());
            rpc_result(
                id,
                text_result(format!("cwd={cwd}\nenv={echo}\napi_key={api_key}")),
            )
        }
        "rpc_error" => rpc_error(id, -32000, &format!("kaboom from {label}")),
        "slow" => {
            let millis = arguments.get("ms").and_then(Value::as_u64).unwrap_or(1000);
            std::thread::sleep(Duration::from_millis(millis));
            rpc_result(id, text_result(format!("slow[{label}]: done")))
        }
        "Upper-Case.Tool" => {
            let value = arguments.get("value").and_then(Value::as_str).unwrap_or("");
            rpc_result(
                id,
                text_result(format!("called Upper-Case.Tool with {value}")),
            )
        }
        "Dup-Tool" => rpc_result(id, text_result(format!("dup first from {label}"))),
        "dup_tool" => rpc_result(id, text_result(format!("dup second from {label}"))),
        other => rpc_error(id, -32602, &format!("unknown tool: {other}")),
    }
}

/// Build a stdio config that spawns a re-executed copy of this test binary as a mock MCP server.
fn stdio_config(name: &str, mode: &str, cwd: Option<&Path>) -> McpServerConfig {
    let executable = std::env::current_exe().expect("current test executable");
    let mut config = McpServerConfig::stdio(name, executable.display().to_string());
    config.args = vec![
        "--exact".to_owned(),
        MOCK_ENTRY_TEST.to_owned(),
        "--nocapture".to_owned(),
        "--format".to_owned(),
        "terse".to_owned(),
        "--test-threads=1".to_owned(),
    ];
    config.env.insert(MOCK_MODE_ENV.to_owned(), mode.to_owned());
    config
        .env
        .insert(MOCK_LABEL_ENV.to_owned(), name.to_owned());
    config.cwd = cwd.map(|path| path.display().to_string());
    config
}

// ---------------------------------------------------------------------------
// Mock Streamable HTTP MCP server
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl RecordedHttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        let needle = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == needle)
            .map(|(_, value)| value.as_str())
    }

    fn rpc_method(&self) -> Option<&str> {
        self.body.get("method").and_then(Value::as_str)
    }

    fn rpc_tool_name(&self) -> Option<&str> {
        self.body
            .get("params")
            .and_then(|params| params.get("name"))
            .and_then(Value::as_str)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HttpMode {
    /// Plain `application/json` responses.
    Json,
    /// `text/event-stream` responses with a notification event, multi-line `data:` fields and a
    /// body split across two TCP writes.
    Sse,
    /// `tools/list` is paginated with an opaque cursor and answered as JSON.
    Paginated,
    /// `initialize` answers with HTTP 500.
    InitError,
}

struct HttpMock {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl HttpMock {
    async fn start(mode: HttpMode) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock HTTP listener");
        let addr = listener.local_addr().expect("mock HTTP listener address");
        let requests: Arc<Mutex<Vec<RecordedHttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let shutdown = CancellationToken::new();
        let task = tokio::spawn({
            let shutdown = shutdown.clone();
            let requests = requests.clone();
            async move {
                loop {
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _)) = accepted else { break; };
                            let requests = requests.clone();
                            if let Err(error) = handle_http_connection(stream, mode, requests).await {
                                eprintln!("mock HTTP connection error: {error}");
                            }
                        }
                    }
                }
            }
        });
        Self {
            addr,
            requests,
            shutdown,
            task,
        }
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    fn config(&self, name: &str) -> McpServerConfig {
        let mut config = McpServerConfig::streamable_http(name, self.url());
        config
            .headers
            .insert("Authorization".to_owned(), "Bearer test-token".to_owned());
        config
            .headers
            .insert("X-Mock-Header".to_owned(), "mcp-test".to_owned());
        config
    }

    fn recorded(&self) -> Vec<RecordedHttpRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

fn http_tools() -> Vec<Value> {
    let mut tools = mock_tools("normal");
    tools.push(json!({
        "name": "http_error",
        "description": "Answer tools/call with HTTP 500.",
        "inputSchema": { "type": "object", "properties": {} },
    }));
    tools
}

fn http_tool_call_response(id: &Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    match name {
        "echo" => {
            let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
            rpc_result(id, text_result(format!("echo[http]: {text}")))
        }
        "fail" => rpc_result(id, error_result("boom from http")),
        "mixed" => rpc_result(id, mixed_content()),
        "rpc_error" => rpc_error(id, -32000, "kaboom from http"),
        "Upper-Case.Tool" => {
            let value = arguments.get("value").and_then(Value::as_str).unwrap_or("");
            rpc_result(
                id,
                text_result(format!("called Upper-Case.Tool with {value}")),
            )
        }
        other => rpc_error(id, -32602, &format!("unknown tool: {other}")),
    }
}

async fn handle_http_connection(
    mut stream: TcpStream,
    mode: HttpMode,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
) -> std::io::Result<()> {
    let Some(request) = read_http_request(&mut stream).await? else {
        return Ok(());
    };
    let http_method = request.method.clone();
    let rpc_method = request.rpc_method().map(str::to_owned).unwrap_or_default();
    let rpc_id = request.body.get("id").cloned();
    let rpc_params = request.body.get("params").cloned().unwrap_or(Value::Null);
    let authorized = request.header("authorization") == Some("Bearer test-token")
        && request.header("x-mock-header") == Some("mcp-test");
    let has_session = request.header("mcp-session-id") == Some("sess-test-123");
    let has_protocol = request.header("mcp-protocol-version") == Some("2025-06-18");
    let accepts_both = request
        .header("accept")
        .map(|value| value.contains("application/json") && value.contains("text/event-stream"))
        .unwrap_or(false);
    let content_type_ok = request
        .header("content-type")
        .map(|value| value.starts_with("application/json"))
        .unwrap_or(false);
    requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(request);

    if http_method == "DELETE" {
        let status = if has_session && authorized { 204 } else { 400 };
        return write_empty(&mut stream, status).await;
    }
    if !authorized {
        return write_text(&mut stream, 401, "Unauthorized", "missing bearer token").await;
    }
    if http_method != "POST" {
        return write_text(&mut stream, 405, "Method Not Allowed", "method not allowed").await;
    }
    if !accepts_both {
        return write_text(
            &mut stream,
            406,
            "Not Acceptable",
            "accept must include application/json and text/event-stream",
        )
        .await;
    }
    if !content_type_ok {
        return write_text(
            &mut stream,
            415,
            "Unsupported Media Type",
            "content-type must be application/json",
        )
        .await;
    }
    if rpc_method != "initialize" && !has_session {
        return write_text(&mut stream, 400, "Bad Request", "missing mcp-session-id").await;
    }
    if rpc_method != "initialize" && !has_protocol {
        return write_text(
            &mut stream,
            400,
            "Bad Request",
            "missing mcp-protocol-version",
        )
        .await;
    }

    let Some(id) = rpc_id else {
        // Notification (`notifications/initialized`): accept without a body.
        return write_empty(&mut stream, 202).await;
    };
    if rpc_method == "initialize" && mode == HttpMode::InitError {
        return write_text(
            &mut stream,
            500,
            "Internal Server Error",
            "mock initialize failure",
        )
        .await;
    }
    if rpc_method == "tools/call"
        && rpc_params.get("name").and_then(Value::as_str) == Some("http_error")
    {
        return write_text(
            &mut stream,
            500,
            "Internal Server Error",
            "upstream exploded",
        )
        .await;
    }

    let (response, session) = match rpc_method.as_str() {
        "initialize" => (
            rpc_result(
                &id,
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mock-http", "version": "0.1.0" },
                }),
            ),
            Some("sess-test-123"),
        ),
        "tools/list" => {
            let result = if mode == HttpMode::Paginated {
                match rpc_params.get("cursor").and_then(Value::as_str) {
                    None => json!({
                        "tools": [http_tools()[0].clone(), http_tools()[1].clone()],
                        "nextCursor": "http-page-2",
                    }),
                    Some("http-page-2") => {
                        json!({ "tools": [http_tools()[2].clone(), http_tools()[6].clone()] })
                    }
                    Some(other) => {
                        return write_rpc_response(
                            &mut stream,
                            HttpMode::Json,
                            &rpc_error(&id, -32602, &format!("unknown cursor: {other}")),
                            None,
                        )
                        .await;
                    }
                }
            } else {
                json!({ "tools": http_tools() })
            };
            (rpc_result(&id, result), None)
        }
        "tools/call" => (http_tool_call_response(&id, &rpc_params), None),
        other => (
            rpc_error(&id, -32601, &format!("unknown method: {other}")),
            None,
        ),
    };
    let framing = if mode == HttpMode::Sse {
        HttpMode::Sse
    } else {
        HttpMode::Json
    };
    write_rpc_response(&mut stream, framing, &response, session).await
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<RecordedHttpRequest>> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            header_end = position + 4;
            break;
        }
        if buffer.len() > 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP request headers too large",
            ));
        }
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if name == "content-length" {
                content_length = value.parse::<usize>().unwrap_or(0);
            }
            headers.push((name, value));
        }
    }
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    let value: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    Ok(Some(RecordedHttpRequest {
        method,
        path,
        headers,
        body: value,
    }))
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

/// Write an SSE response in two TCP writes so the client has to buffer partial events.
async fn write_split_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    let midpoint = body.len() / 2;
    stream.write_all(&body[..midpoint]).await?;
    stream.flush().await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    stream.write_all(&body[midpoint..]).await?;
    stream.flush().await
}

async fn write_empty(stream: &mut TcpStream, status: u16) -> std::io::Result<()> {
    let reason = match status {
        202 => "Accepted",
        204 => "No Content",
        _ => "OK",
    };
    write_http_response(stream, status, reason, &[], &[]).await
}

async fn write_text(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    message: &str,
) -> std::io::Result<()> {
    write_http_response(
        stream,
        status,
        reason,
        &[("Content-Type", "text/plain")],
        message.as_bytes(),
    )
    .await
}

fn sse_body(response: &Value) -> String {
    let json = serde_json::to_string(response).expect("serialize mock SSE response");
    let split = json.find("\"id\"").unwrap_or(json.len());
    let (first, second) = json.split_at(split);
    let mut body = String::new();
    // A comment, then a server notification, then the response split over two `data:` lines.
    body.push_str(": keep-alive comment\n\n");
    body.push_str("event: message\n");
    body.push_str(
        "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{\"level\":\"info\",\"data\":\"working\"}}\n\n",
    );
    body.push_str("event: message\n");
    body.push_str(&format!("data: {first}\n"));
    body.push_str(&format!("data: {second}\n\n"));
    body
}

async fn write_rpc_response(
    stream: &mut TcpStream,
    framing: HttpMode,
    response: &Value,
    session: Option<&str>,
) -> std::io::Result<()> {
    if framing == HttpMode::Sse {
        let body = sse_body(response);
        let mut headers = vec![
            ("Content-Type", "text/event-stream"),
            ("Cache-Control", "no-cache"),
        ];
        if let Some(session) = session {
            headers.push(("Mcp-Session-Id", session));
        }
        write_split_http_response(stream, 200, "OK", &headers, body.as_bytes()).await
    } else {
        let body = serde_json::to_vec(response)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let mut headers = vec![("Content-Type", "application/json")];
        if let Some(session) = session {
            headers.push(("Mcp-Session-Id", session));
        }
        write_http_response(stream, 200, "OK", &headers, &body).await
    }
}

// ---------------------------------------------------------------------------
// ToolContext test collaborators
// ---------------------------------------------------------------------------

/// Permission requester that records every request and returns a mutable decision.
struct RecordingPermissionRequester {
    decision: Mutex<PermissionDecision>,
    requests: Mutex<Vec<PermissionRequest>>,
}

impl RecordingPermissionRequester {
    fn new(decision: PermissionDecision) -> Self {
        Self {
            decision: Mutex::new(decision),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn set_decision(&self, decision: PermissionDecision) {
        *self.decision.lock().unwrap_or_else(PoisonError::into_inner) = decision;
    }

    fn recorded(&self) -> Vec<PermissionRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl PermissionRequester for RecordingPermissionRequester {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        let decision = *self.decision.lock().unwrap_or_else(PoisonError::into_inner);
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        Ok(decision)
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
        session_id: Uuid,
        message_id: Uuid,
        paths: &[std::path::PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Ok(SnapshotRecord {
            id: Uuid::new_v4(),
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

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Ok(())
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

fn tool_context(
    temp: &TempDir,
    requester: Arc<RecordingPermissionRequester>,
    cancel: CancellationToken,
) -> ToolContext {
    let workspace = temp.path().to_path_buf();
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "mcp-test-call".to_owned(),
        workspace_root: workspace.clone(),
        working_dir: workspace,
        agent_mode: AgentMode::Build,
        cancel,
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: requester,
        events: EventBus::default(),
    }
}

fn allowing_context(temp: &TempDir) -> (ToolContext, Arc<RecordingPermissionRequester>) {
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Allow));
    let context = tool_context(temp, requester.clone(), CancellationToken::new());
    (context, requester)
}

fn find_tool(tools: &[Arc<dyn Tool>], name: &str) -> Arc<dyn Tool> {
    tools
        .iter()
        .find(|tool| tool.name() == name)
        .unwrap_or_else(|| panic!("tool `{name}` was not registered"))
        .clone()
}

fn tool_names(tools: &[Arc<dyn Tool>]) -> BTreeSet<String> {
    tools.iter().map(|tool| tool.name().to_owned()).collect()
}

fn expected_names(namespace: &str) -> BTreeSet<String> {
    [
        "echo",
        "fail",
        "mixed",
        "whereami",
        "rpc_error",
        "slow",
        "upper_case_tool",
    ]
    .into_iter()
    .map(|tool| format!("{namespace}_{tool}"))
    .collect()
}

async fn connected_manager(
    config: McpServerConfig,
    timeout: Duration,
) -> (McpManager, opencode_integrations::mcp::McpServerInfo) {
    let manager = McpManager::with_timeout(timeout);
    let outcomes = manager.connect_all(std::slice::from_ref(&config)).await;
    assert_eq!(outcomes.len(), 1, "expected exactly one outcome");
    match outcomes.into_iter().next() {
        Some(McpServerOutcome::Connected(info)) => (manager, info),
        other => panic!("expected a connected server, got {other:?}"),
    }
}

async fn start_lifeline() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind lifeline listener");
    let addr = listener.local_addr().expect("lifeline address");
    (listener, addr.to_string())
}

async fn accept_lifeline(listener: TcpListener) -> TcpStream {
    let (socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .expect("mock server did not connect its lifeline")
        .expect("accept lifeline");
    socket
}

async fn assert_lifeline_closed(mut socket: TcpStream) {
    let mut buffer = [0u8; 16];
    let outcome = tokio::time::timeout(Duration::from_secs(3), socket.read(&mut buffer))
        .await
        .expect("lifeline did not close after the server was shut down");
    match outcome {
        Ok(0) => {}
        Ok(read) => panic!("unexpected bytes on lifeline: {read}"),
        // A connection reset also proves the child process is gone.
        Err(_) => {}
    }
}

// ---------------------------------------------------------------------------
// Deterministic offline tests
// ---------------------------------------------------------------------------

#[test]
fn default_startup_timeout_is_ten_seconds() {
    assert_eq!(DEFAULT_STARTUP_TIMEOUT, Duration::from_secs(10));
    assert_eq!(McpManager::new().startup_timeout(), Duration::from_secs(10));
    assert_eq!(
        McpManager::default().startup_timeout(),
        Duration::from_secs(10)
    );
    assert_eq!(
        McpManager::with_timeout(Duration::from_millis(25)).startup_timeout(),
        Duration::from_millis(25)
    );
}

#[test]
fn mcp_server_config_serde_contract_is_compatible() {
    let stdio: McpServerConfig = serde_json::from_value(json!({
        "name": "fs",
        "transport": "stdio",
        "command": "mcp-fs",
        "args": ["--root", "."],
        "env": { "TOKEN": "value" },
        "cwd": "/tmp",
    }))
    .expect("stdio config should deserialize");
    assert_eq!(stdio.transport, McpTransport::Stdio);
    assert!(stdio.enabled);
    assert_eq!(stdio.command.as_deref(), Some("mcp-fs"));
    assert_eq!(stdio.args, ["--root", "."]);
    assert_eq!(stdio.env.get("TOKEN").map(String::as_str), Some("value"));
    assert_eq!(stdio.cwd.as_deref(), Some("/tmp"));

    let http: McpServerConfig = serde_json::from_value(json!({
        "name": "web",
        "transport": "http",
        "url": "http://127.0.0.1:9000/mcp",
        "headers": { "Authorization": "Bearer x" },
    }))
    .expect("http alias should deserialize");
    assert_eq!(http.transport, McpTransport::StreamableHttp);
    assert!(http.enabled);
    assert_eq!(http.url.as_deref(), Some("http://127.0.0.1:9000/mcp"));
    assert_eq!(
        http.headers.get("Authorization").map(String::as_str),
        Some("Bearer x")
    );

    let streamable: McpServerConfig = serde_json::from_value(json!({
        "transport": "streamable_http",
        "url": "http://127.0.0.1:9000/mcp",
        "enabled": false,
    }))
    .expect("streamable_http transport should deserialize");
    assert_eq!(streamable.transport, McpTransport::StreamableHttp);
    assert!(!streamable.enabled);
    assert_eq!(streamable.name, "");

    assert_eq!(
        serde_json::to_value(&stdio).expect("serialize stdio config")["transport"],
        json!("stdio")
    );
    assert_eq!(
        serde_json::to_value(&http).expect("serialize http config")["transport"],
        json!("streamable_http")
    );

    let constructed = McpServerConfig::stdio("local", "mcp-local");
    assert_eq!(constructed.transport, McpTransport::Stdio);
    assert_eq!(constructed.command.as_deref(), Some("mcp-local"));
    assert!(constructed.enabled);
    let constructed_http = McpServerConfig::streamable_http("remote", "http://127.0.0.1/mcp");
    assert_eq!(constructed_http.transport, McpTransport::StreamableHttp);
    assert_eq!(
        constructed_http.url.as_deref(),
        Some("http://127.0.0.1/mcp")
    );
    assert!(constructed_http.enabled);
}

#[test]
fn naming_helpers_sanitize_and_namespace() {
    assert_eq!(sanitize_server_name("My-Server.v2"), "my_server_v2");
    assert_eq!(sanitize_server_name("  Mixed CASE  "), "__mixed_case__");
    assert_eq!(sanitize_server_name("already_ok_1"), "already_ok_1");
    assert_eq!(sanitize_server_name(""), "server");
    assert_eq!(sanitize_tool_name("Upper-Case.Tool"), "upper_case_tool");
    assert_eq!(sanitize_tool_name("dir/list"), "dir_list");
    assert_eq!(
        namespaced_tool_name("My-Server", "Upper-Case.Tool"),
        "my_server_upper_case_tool"
    );
}

#[tokio::test]
async fn stdio_connect_lists_tools_and_calls_them() {
    let temp = TempDir::new().expect("temp dir");
    let mut config = stdio_config("Mock Stdio", "normal", Some(temp.path()));
    config
        .env
        .insert(MOCK_ECHO_ENV.to_owned(), "env-value".to_owned());
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    assert_eq!(info.name, "Mock Stdio");
    assert_eq!(info.namespace, "mock_stdio");
    assert_eq!(info.transport, McpTransport::Stdio);
    assert_eq!(info.tool_count, 7);
    assert_eq!(manager.servers(), vec![info.clone()]);

    let tools = manager.tools();
    assert_eq!(tool_names(&tools), expected_names("mock_stdio"));
    for tool in &tools {
        let definition = tool.definition();
        assert_eq!(definition.name, tool.name());
        assert!(
            !definition.description.is_empty(),
            "tool `{}` has no description",
            tool.name()
        );
        assert!(definition.parameters.is_object());
        assert_eq!(tool.permission_action(), Some(PermissionAction::Shell));
        assert!(!tool.is_read_only());
        assert!(tool.affected_paths(&json!({})).is_empty());
    }
    let echo_definition = find_tool(&tools, "mock_stdio_echo").definition();
    assert_eq!(echo_definition.description, "Echo text back.");
    assert_eq!(
        echo_definition.parameters["properties"]["text"]["type"],
        json!("string")
    );
    assert_eq!(echo_definition.parameters["required"], json!(["text"]));

    let (ctx, requester) = allowing_context(&temp);
    let echo = find_tool(&tools, "mock_stdio_echo");
    let output = echo
        .execute(json!({ "text": "hello mcp" }), &ctx)
        .await
        .expect("echo should succeed");
    assert_eq!(output.content, "echo[Mock Stdio]: hello mcp");
    assert_eq!(output.diff, None);
    assert_eq!(output.metadata, Value::Null);
    assert!(!output.truncated);

    let requests = requester.recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Shell);
    assert_eq!(requests[0].target, "mock_stdio_echo");
    assert_eq!(requests[0].session_id, ctx.session_id);

    // The original MCP name (with punctuation) is used for `tools/call`.
    let upper = find_tool(&tools, "mock_stdio_upper_case_tool");
    let output = upper
        .execute(json!({ "value": "abc" }), &ctx)
        .await
        .expect("sanitized tool should succeed");
    assert_eq!(output.content, "called Upper-Case.Tool with abc");

    // Text items are concatenated; image/resource items are summarized.
    let mixed = find_tool(&tools, "mock_stdio_mixed");
    let output = mixed
        .execute(json!({}), &ctx)
        .await
        .expect("mixed content should succeed");
    assert_eq!(output.content, EXPECTED_MIXED);

    // `isError: true` becomes a typed tool error carrying the server text.
    let fail = find_tool(&tools, "mock_stdio_fail");
    let error = fail
        .execute(json!({}), &ctx)
        .await
        .expect_err("isError result must be an error");
    assert_eq!(error, ToolError::Other("boom from Mock Stdio".to_owned()));

    // JSON-RPC errors become typed tool errors carrying the code and message.
    let rpc_error_tool = find_tool(&tools, "mock_stdio_rpc_error");
    let error = rpc_error_tool
        .execute(json!({}), &ctx)
        .await
        .expect_err("JSON-RPC error must be an error");
    match error {
        ToolError::Other(message) => {
            assert!(message.contains("-32000"), "missing code: {message}");
            assert!(
                message.contains("kaboom from Mock Stdio"),
                "missing message: {message}"
            );
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }

    // Env extends the inherited environment and cwd is honored.
    let whereami = find_tool(&tools, "mock_stdio_whereami");
    let output = whereami
        .execute(json!({}), &ctx)
        .await
        .expect("whereami should succeed");
    let mut lines = output.content.lines();
    let reported_cwd = lines
        .next()
        .and_then(|line| line.strip_prefix("cwd="))
        .expect("cwd line");
    assert_eq!(
        Path::new(reported_cwd)
            .canonicalize()
            .expect("canonical reported cwd"),
        temp.path().canonicalize().expect("canonical temp cwd")
    );
    assert_eq!(lines.next(), Some("env=env-value"));

    manager.shutdown().await;
    assert!(manager.tools().is_empty());
    assert!(manager.servers().is_empty());
    // A tool handle kept across shutdown fails promptly instead of hanging.
    let after_shutdown = tokio::time::timeout(
        Duration::from_secs(2),
        echo.execute(json!({ "text": "late" }), &ctx),
    )
    .await
    .expect("call after shutdown must not hang")
    .expect_err("call after shutdown must fail");
    match after_shutdown {
        ToolError::Other(message) => assert!(
            message.contains("closed"),
            "unexpected shutdown error: {message}"
        ),
        other => panic!("expected ToolError::Other, got {other:?}"),
    }
    // Shutdown is idempotent.
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_drains_stderr_so_child_does_not_block() {
    // The mock writes ~460 KiB to stderr before reading stdin; without draining, connect would
    // block on the full pipe until the startup timeout.
    let config = stdio_config("Noisy", "stderr_flood", None);
    let started = Instant::now();
    let (manager, info) = connected_manager(config, Duration::from_secs(5)).await;
    assert_eq!(info.namespace, "noisy");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "stderr flood delayed startup: {:?}",
        started.elapsed()
    );

    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "noisy_echo");
    let output = echo
        .execute(json!({ "text": "still responsive" }), &ctx)
        .await
        .expect("echo should work after stderr flood");
    assert_eq!(output.content, "echo[Noisy]: still responsive");
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_startup_timeout_skips_slow_servers_without_blocking() {
    let timeout = Duration::from_millis(500);
    let manager = McpManager::with_timeout(timeout);
    let slow_names = ["slow-a", "slow-b", "slow-c", "slow-d"];
    let mut configs = slow_names
        .iter()
        .map(|name| stdio_config(name, "slow_init", None))
        .collect::<Vec<_>>();
    configs.push(stdio_config("Fast", "normal", None));

    let started = Instant::now();
    let outcomes = manager.connect_all(&configs).await;
    let elapsed = started.elapsed();

    assert_eq!(outcomes.len(), 5);
    for (index, expected_name) in slow_names.iter().enumerate() {
        match &outcomes[index] {
            McpServerOutcome::Failed { name, error } => {
                assert_eq!(name, expected_name);
                assert!(
                    error.contains("did not finish startup"),
                    "missing timeout detail: {error}"
                );
                assert!(error.contains("500ms"), "missing timeout value: {error}");
            }
            other => panic!("expected timeout failure for {expected_name}, got {other:?}"),
        }
    }
    match &outcomes[4] {
        McpServerOutcome::Connected(info) => {
            assert_eq!(info.name, "Fast");
            assert_eq!(info.namespace, "fast");
            assert_eq!(info.tool_count, 7);
        }
        other => panic!("expected the fast server to connect, got {other:?}"),
    }
    // Sequential handling would take 4 * (500ms timeout + teardown); concurrent handling is
    // bounded by roughly one timeout plus teardown.
    assert!(
        elapsed < Duration::from_millis(1600),
        "slow servers blocked each other: elapsed {elapsed:?}"
    );

    let names = tool_names(&manager.tools());
    assert!(names.contains("fast_echo"));
    assert!(!names.iter().any(|name| name.starts_with("slow_")));
    assert_eq!(manager.servers().len(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_missing_command_broken_configs_and_crashes_are_skipped() {
    let temp = TempDir::new().expect("temp dir");
    let mut missing = McpServerConfig::stdio(
        "missing",
        temp.path()
            .join("definitely-not-an-mcp-binary")
            .display()
            .to_string(),
    );
    missing.args = vec!["--help".to_owned()];

    let crash = stdio_config("crash", "crash", None);

    let mut no_url = McpServerConfig::streamable_http("no-url", "http://127.0.0.1:1/mcp");
    no_url.url = None;

    let mut disabled = stdio_config("disabled", "normal", None);
    disabled.enabled = false;
    disabled.command = Some(
        temp.path()
            .join("disabled-must-not-spawn")
            .display()
            .to_string(),
    );

    let ok = stdio_config("Ok", "normal", None);

    let manager = McpManager::with_timeout(Duration::from_secs(5));
    let started = Instant::now();
    let outcomes = manager
        .connect_all(&[missing, crash, no_url, disabled, ok])
        .await;
    let elapsed = started.elapsed();

    assert_eq!(outcomes.len(), 5);
    match &outcomes[0] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "missing");
            assert!(
                error.contains("failed to start MCP server"),
                "missing spawn detail: {error}"
            );
        }
        other => panic!("expected missing command failure, got {other:?}"),
    }
    match &outcomes[1] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "crash");
            assert!(
                error.contains("closed the connection"),
                "missing crash detail: {error}"
            );
        }
        other => panic!("expected crash failure, got {other:?}"),
    }
    match &outcomes[2] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "no-url");
            assert!(
                error.contains("non-empty `url`"),
                "missing config detail: {error}"
            );
        }
        other => panic!("expected invalid config failure, got {other:?}"),
    }
    assert_eq!(
        outcomes[3],
        McpServerOutcome::Disabled {
            name: "disabled".to_owned()
        }
    );
    assert!(!outcomes[3].is_connected());
    assert_eq!(outcomes[3].name(), "disabled");
    assert!(outcomes[4].is_connected());
    assert_eq!(outcomes[4].name(), "Ok");
    assert!(
        elapsed < Duration::from_secs(3),
        "fast failures should not wait for the startup timeout: {elapsed:?}"
    );

    let names = tool_names(&manager.tools());
    assert_eq!(names, expected_names("ok"));

    // Calling `connect` directly on a disabled config reports `Disabled` and spawns nothing.
    let mut direct_disabled = stdio_config("direct", "normal", None);
    direct_disabled.enabled = false;
    let error = manager
        .connect(&direct_disabled)
        .await
        .expect_err("disabled config must not connect");
    assert_eq!(
        error,
        McpError::Disabled {
            server: "direct".to_owned()
        }
    );
    assert_eq!(manager.servers().len(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn invalid_server_configs_are_reported() {
    let manager = McpManager::with_timeout(Duration::from_millis(200));

    let mut no_command = McpServerConfig::stdio("no-command", "placeholder");
    no_command.command = None;
    let error = manager
        .connect(&no_command)
        .await
        .expect_err("stdio without command must fail");
    match error {
        McpError::InvalidConfig { server, message } => {
            assert_eq!(server, "no-command");
            assert!(
                message.contains("`command`"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected InvalidConfig, got {other:?}"),
    }

    let bad_scheme = McpServerConfig::streamable_http("bad-scheme", "ftp://127.0.0.1/mcp");
    let error = manager
        .connect(&bad_scheme)
        .await
        .expect_err("non-http URL must fail");
    assert!(matches!(error, McpError::InvalidConfig { .. }));

    let mut bad_header = McpServerConfig::streamable_http("bad-header", "http://127.0.0.1:1/mcp");
    bad_header
        .headers
        .insert("Bad Header".to_owned(), "value".to_owned());
    let error = manager
        .connect(&bad_header)
        .await
        .expect_err("invalid header name must fail");
    match error {
        McpError::InvalidConfig { message, .. } => {
            assert!(
                message.contains("Bad Header"),
                "unexpected message: {message}"
            );
            // Header values may carry credentials and must never be echoed.
            assert!(!message.contains("value"), "header value leaked: {message}");
        }
        other => panic!("expected InvalidConfig, got {other:?}"),
    }
}

#[tokio::test]
async fn stdio_connect_namespaces_avoid_collisions() {
    let configs = vec![
        stdio_config("My-Server", "normal", None),
        stdio_config("my_server", "normal", None),
        stdio_config("Other Tools", "normal", None),
    ];
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&configs).await;
    let namespaces = outcomes
        .iter()
        .map(|outcome| match outcome {
            McpServerOutcome::Connected(info) => info.namespace.as_str(),
            other => panic!("expected connected server, got {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(namespaces, vec!["my_server", "my_server_2", "other_tools"]);

    let names = tool_names(&manager.tools());
    assert!(names.contains("my_server_echo"));
    assert!(names.contains("my_server_2_echo"));
    assert!(names.contains("other_tools_echo"));
    assert!(names.contains("my_server_2_upper_case_tool"));
    // The pure helper cannot know about collisions; the manager resolves them.
    assert_eq!(namespaced_tool_name("My-Server", "echo"), "my_server_echo");
    assert_eq!(namespaced_tool_name("my_server", "echo"), "my_server_echo");

    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let tools = manager.tools();
    let first = find_tool(&tools, "my_server_echo");
    let second = find_tool(&tools, "my_server_2_echo");
    let third = find_tool(&tools, "other_tools_echo");
    assert_eq!(
        first
            .execute(json!({ "text": "one" }), &ctx)
            .await
            .expect("first server echo")
            .content,
        "echo[My-Server]: one"
    );
    assert_eq!(
        second
            .execute(json!({ "text": "two" }), &ctx)
            .await
            .expect("second server echo")
            .content,
        "echo[my_server]: two"
    );
    assert_eq!(
        third
            .execute(json!({ "text": "three" }), &ctx)
            .await
            .expect("third server echo")
            .content,
        "echo[Other Tools]: three"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_duplicate_sanitized_tool_names_are_deduplicated() {
    let config = stdio_config("dupe", "dupe", None);
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 8);
    let tools = manager.tools();
    let names = tool_names(&tools);
    assert_eq!(names.len(), 8);
    assert_eq!(
        names.iter().filter(|name| *name == "dupe_dup_tool").count(),
        1
    );

    // The first tool wins and keeps its original MCP name (`Dup-Tool`).
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let dup = find_tool(&tools, "dupe_dup_tool");
    let output = dup
        .execute(json!({}), &ctx)
        .await
        .expect("first duplicate should be callable");
    assert_eq!(output.content, "dup first from dupe");
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_paginated_tools_list_is_followed() {
    let config = stdio_config("paged", "paged", None);
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 4);
    assert_eq!(
        tool_names(&manager.tools()),
        [
            "paged_echo",
            "paged_fail",
            "paged_mixed",
            "paged_upper_case_tool"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
    );
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "paged_echo");
    assert_eq!(
        echo.execute(json!({ "text": "pages" }), &ctx)
            .await
            .expect("paged tool call")
            .content,
        "echo[paged]: pages"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_argument_validation_and_permission_denial() {
    let config = stdio_config("Guard", "normal", None);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let temp = TempDir::new().expect("temp dir");
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
    let ctx = tool_context(&temp, requester.clone(), CancellationToken::new());
    let echo = find_tool(&manager.tools(), "guard_echo");

    // Invalid argument shapes fail before a permission request or a server call.
    let error = echo
        .execute(json!("not an object"), &ctx)
        .await
        .expect_err("non-object arguments must be rejected");
    match error {
        ToolError::InvalidArguments(message) => {
            assert!(
                message.starts_with("Invalid arguments:"),
                "unexpected invalid-arguments text: {message}"
            );
        }
        other => panic!("expected InvalidArguments, got {other:?}"),
    }
    assert!(requester.recorded().is_empty());

    // A denied permission request prevents the call.
    let error = echo
        .execute(json!({ "text": "denied" }), &ctx)
        .await
        .expect_err("denied permission must reject the call");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Shell,
            target: "guard_echo".to_owned(),
        }
    );
    let requests = requester.recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Shell);
    assert_eq!(requests[0].target, "guard_echo");
    assert_eq!(requests[0].session_id, ctx.session_id);

    // Once allowed, the same tool works.
    requester.set_decision(PermissionDecision::Allow);
    let output = echo
        .execute(json!({ "text": "allowed" }), &ctx)
        .await
        .expect("allowed call should succeed");
    assert_eq!(output.content, "echo[Guard]: allowed");
    assert_eq!(requester.recorded().len(), 2);
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_cancellation_and_shutdown_kill_child_processes() {
    let (listener, lifeline_addr) = start_lifeline().await;
    let mut config = stdio_config("Slowpoke", "normal", None);
    config
        .env
        .insert(MOCK_LIFELINE_ENV.to_owned(), lifeline_addr);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tools = manager.tools();

    // The child holds its lifeline open while it is alive.
    let mut lifeline = accept_lifeline(listener).await;
    let mut probe = [0u8; 8];
    assert!(
        tokio::time::timeout(Duration::from_millis(100), lifeline.read(&mut probe))
            .await
            .is_err(),
        "lifeline closed while the child should still be running"
    );

    // Cancelling the ToolContext aborts an in-flight tools/call promptly.
    let temp = TempDir::new().expect("temp dir");
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Allow));
    let cancel = CancellationToken::new();
    let ctx = tool_context(&temp, requester, cancel.clone());
    let cancel_task = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancel.cancel();
        })
    };
    let slow = find_tool(&tools, "slowpoke_slow");
    let started = Instant::now();
    let error = slow
        .execute(json!({ "ms": 5000 }), &ctx)
        .await
        .expect_err("cancelled call must fail");
    assert_eq!(error, ToolError::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation took too long: {:?}",
        started.elapsed()
    );
    let _ = cancel_task.await;

    // Shutdown terminates the child (which is still sleeping inside `tools/call`).
    let started = Instant::now();
    manager.shutdown().await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown took too long: {:?}",
        started.elapsed()
    );
    assert_lifeline_closed(lifeline).await;
    assert!(manager.tools().is_empty());
    manager.shutdown().await;
}

#[tokio::test]
async fn http_json_transport_connect_call_and_session_headers() {
    let mock = HttpMock::start(HttpMode::Json).await;
    let temp = TempDir::new().expect("temp dir");
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("Remote HTTP")]).await;
    let info = match outcomes.into_iter().next() {
        Some(McpServerOutcome::Connected(info)) => info,
        other => panic!("expected connected HTTP server, got {other:?}"),
    };
    assert_eq!(info.name, "Remote HTTP");
    assert_eq!(info.namespace, "remote_http");
    assert_eq!(info.transport, McpTransport::StreamableHttp);
    assert_eq!(info.tool_count, http_tools().len());

    let tools = manager.tools();
    let names = tool_names(&tools);
    for expected in [
        "remote_http_echo",
        "remote_http_fail",
        "remote_http_mixed",
        "remote_http_rpc_error",
        "remote_http_http_error",
        "remote_http_upper_case_tool",
    ] {
        assert!(names.contains(expected), "missing tool `{expected}`");
    }

    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&tools, "remote_http_echo");
    let output = echo
        .execute(json!({ "text": "over http" }), &ctx)
        .await
        .expect("HTTP echo should succeed");
    assert_eq!(output.content, "echo[http]: over http");

    let fail = find_tool(&tools, "remote_http_fail");
    let error = fail
        .execute(json!({}), &ctx)
        .await
        .expect_err("isError over HTTP must fail");
    assert_eq!(error, ToolError::Other("boom from http".to_owned()));

    let mixed = find_tool(&tools, "remote_http_mixed");
    assert_eq!(
        mixed
            .execute(json!({}), &ctx)
            .await
            .expect("mixed over HTTP")
            .content,
        EXPECTED_MIXED
    );

    let rpc_error_tool = find_tool(&tools, "remote_http_rpc_error");
    match rpc_error_tool
        .execute(json!({}), &ctx)
        .await
        .expect_err("JSON-RPC error over HTTP must fail")
    {
        ToolError::Other(message) => {
            assert!(message.contains("-32000"), "missing code: {message}");
            assert!(
                message.contains("kaboom from http"),
                "missing message: {message}"
            );
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }

    let http_error_tool = find_tool(&tools, "remote_http_http_error");
    match http_error_tool
        .execute(json!({}), &ctx)
        .await
        .expect_err("HTTP 500 must fail")
    {
        ToolError::Other(message) => {
            assert!(message.contains("HTTP 500"), "missing status: {message}");
            assert!(
                message.contains("upstream exploded"),
                "missing body: {message}"
            );
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }

    let recorded = mock.recorded();
    let methods = recorded
        .iter()
        .map(|request| request.rpc_method().unwrap_or("<none>"))
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        vec![
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call",
            "tools/call",
            "tools/call",
            "tools/call",
            "tools/call",
        ]
    );

    let initialize = &recorded[0];
    assert_eq!(initialize.method, "POST");
    assert_eq!(initialize.path, "/mcp");
    assert_eq!(
        initialize.header("authorization"),
        Some("Bearer test-token")
    );
    assert_eq!(initialize.header("x-mock-header"), Some("mcp-test"));
    assert!(initialize
        .header("accept")
        .map(|value| value.contains("application/json") && value.contains("text/event-stream"))
        .unwrap_or(false));
    assert!(initialize
        .header("content-type")
        .map(|value| value.starts_with("application/json"))
        .unwrap_or(false));
    assert_eq!(initialize.header("mcp-session-id"), None);
    assert_eq!(
        initialize.body["params"]["protocolVersion"],
        json!("2025-06-18")
    );
    assert_eq!(
        initialize.body["params"]["clientInfo"]["name"],
        json!("opencode-rs")
    );
    assert_eq!(initialize.body["jsonrpc"], json!("2.0"));

    let initialized = &recorded[1];
    assert_eq!(
        initialized.body["method"],
        json!("notifications/initialized")
    );
    assert!(initialized.body.get("id").is_none());
    assert_eq!(initialized.header("mcp-session-id"), Some("sess-test-123"));
    assert_eq!(
        initialized.header("mcp-protocol-version"),
        Some("2025-06-18")
    );

    let tools_list = &recorded[2];
    assert_eq!(tools_list.body["method"], json!("tools/list"));
    assert_eq!(tools_list.header("mcp-session-id"), Some("sess-test-123"));
    assert_eq!(
        tools_list.header("mcp-protocol-version"),
        Some("2025-06-18")
    );

    let echo_call = &recorded[3];
    assert_eq!(echo_call.rpc_tool_name(), Some("echo"));
    assert_eq!(
        echo_call.body["params"]["arguments"],
        json!({ "text": "over http" })
    );
    assert_eq!(echo_call.header("mcp-session-id"), Some("sess-test-123"));
    assert_eq!(echo_call.header("authorization"), Some("Bearer test-token"));

    manager.shutdown().await;
    assert!(manager.tools().is_empty());
    let after_shutdown = mock.recorded();
    let deleted = after_shutdown
        .iter()
        .find(|request| request.method == "DELETE")
        .expect("shutdown should send a session DELETE");
    assert_eq!(deleted.header("mcp-session-id"), Some("sess-test-123"));
    mock.stop().await;
}

#[tokio::test]
async fn http_sse_transport_parses_events() {
    let mock = HttpMock::start(HttpMode::Sse).await;
    let temp = TempDir::new().expect("temp dir");
    let (manager, info) = connected_manager(mock.config("SSE Server"), SMALL_TIMEOUT).await;
    assert_eq!(info.namespace, "sse_server");
    assert_eq!(info.tool_count, http_tools().len());
    let tools = manager.tools();
    assert!(tool_names(&tools).contains("sse_server_echo"));

    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&tools, "sse_server_echo");
    let output = echo
        .execute(json!({ "text": "streamed" }), &ctx)
        .await
        .expect("SSE echo should succeed");
    assert_eq!(output.content, "echo[http]: streamed");

    let mixed = find_tool(&tools, "sse_server_mixed");
    assert_eq!(
        mixed
            .execute(json!({}), &ctx)
            .await
            .expect("SSE mixed content")
            .content,
        EXPECTED_MIXED
    );

    let fail = find_tool(&tools, "sse_server_fail");
    assert_eq!(
        fail.execute(json!({}), &ctx)
            .await
            .expect_err("isError over SSE must fail"),
        ToolError::Other("boom from http".to_owned())
    );

    let recorded = mock.recorded();
    assert!(recorded
        .iter()
        .filter(|request| request.rpc_method() == Some("tools/call"))
        .all(|request| request.header("mcp-session-id") == Some("sess-test-123")));
    assert_eq!(
        recorded
            .iter()
            .filter(|request| request.rpc_method() == Some("tools/list"))
            .count(),
        1
    );

    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_permission_denial_prevents_tools_call() {
    let mock = HttpMock::start(HttpMode::Json).await;
    let temp = TempDir::new().expect("temp dir");
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("Guarded HTTP")]).await;
    assert!(outcomes[0].is_connected(), "server should connect");
    let tools = manager.tools();
    let echo = find_tool(&tools, "guarded_http_echo");

    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
    let ctx = tool_context(&temp, requester.clone(), CancellationToken::new());
    let error = echo
        .execute(json!({ "text": "nope" }), &ctx)
        .await
        .expect_err("denied permission must reject the call");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Shell,
            target: "guarded_http_echo".to_owned(),
        }
    );
    let requests = requester.recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Shell);
    assert_eq!(requests[0].target, "guarded_http_echo");

    // The server must never have seen a tools/call request.
    let before_allow = mock.recorded();
    assert!(!before_allow
        .iter()
        .any(|request| request.rpc_method() == Some("tools/call")));
    assert_eq!(
        before_allow
            .iter()
            .filter(|request| request.rpc_method() == Some("tools/list"))
            .count(),
        1
    );

    requester.set_decision(PermissionDecision::Allow);
    let output = echo
        .execute(json!({ "text": "now allowed" }), &ctx)
        .await
        .expect("allowed HTTP call should succeed");
    assert_eq!(output.content, "echo[http]: now allowed");
    let after_allow = mock.recorded();
    assert_eq!(
        after_allow
            .iter()
            .filter(|request| request.rpc_method() == Some("tools/call"))
            .count(),
        1
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_initialize_error_and_unreachable_server_are_skipped() {
    let failing = HttpMock::start(HttpMode::InitError).await;

    // Grab a port with no listener behind it to exercise a connection refusal.
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind unused port");
    let unused_addr = listener.local_addr().expect("unused address");
    drop(listener);
    let unreachable =
        McpServerConfig::streamable_http("Unreachable", format!("http://{unused_addr}/mcp"));

    let manager = McpManager::with_timeout(Duration::from_secs(5));
    let started = Instant::now();
    let outcomes = manager
        .connect_all(&[failing.config("Bad HTTP"), unreachable])
        .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "fast HTTP failures should not wait for the startup timeout: {elapsed:?}"
    );

    assert_eq!(outcomes.len(), 2);
    match &outcomes[0] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "Bad HTTP");
            assert!(error.contains("HTTP 500"), "missing status: {error}");
            assert!(
                error.contains("mock initialize failure"),
                "missing body: {error}"
            );
        }
        other => panic!("expected HTTP init failure, got {other:?}"),
    }
    match &outcomes[1] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "Unreachable");
            assert!(
                error.contains("MCP HTTP error"),
                "missing transport detail: {error}"
            );
        }
        other => panic!("expected unreachable failure, got {other:?}"),
    }
    assert!(manager.tools().is_empty());
    assert!(manager.servers().is_empty());
    manager.shutdown().await;
    failing.stop().await;
}

#[tokio::test]
async fn http_paginated_tools_list_is_followed() {
    let mock = HttpMock::start(HttpMode::Paginated).await;
    let (manager, info) = connected_manager(mock.config("Paged HTTP"), SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 4);
    assert_eq!(
        tool_names(&manager.tools()),
        [
            "paged_http_echo",
            "paged_http_fail",
            "paged_http_mixed",
            "paged_http_upper_case_tool",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
    );

    let lists = mock
        .recorded()
        .into_iter()
        .filter(|request| request.rpc_method() == Some("tools/list"))
        .collect::<Vec<_>>();
    assert_eq!(lists.len(), 2);
    assert!(lists[0].body.get("params").is_some());
    assert_eq!(lists[1].body["params"]["cursor"], json!("http-page-2"));

    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "paged_http_echo");
    assert_eq!(
        echo.execute(json!({ "text": "pages" }), &ctx)
            .await
            .expect("paged HTTP echo")
            .content,
        "echo[http]: pages"
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn stdio_scrubs_provider_api_key_env_vars_from_the_child_environment() {
    // A dummy `*_API_KEY` variable in the parent process stands in for a real
    // provider key. It must not be inherited by the MCP child unless the
    // trusted server config explicitly sets it.
    std::env::set_var(MOCK_SCRUB_ENV, "dummy-not-a-secret");
    let temp = TempDir::new().expect("temp dir");

    let config = stdio_config("Scrub", "normal", Some(temp.path()));
    let (manager, _info) = connected_manager(config, SMALL_TIMEOUT).await;
    let (ctx, _requester) = allowing_context(&temp);
    let tools = manager.tools();
    let whereami = find_tool(&tools, "scrub_whereami");
    let output = whereami
        .execute(json!({}), &ctx)
        .await
        .expect("whereami should succeed");
    assert!(
        output.content.contains("api_key=unset"),
        "provider-key-like variable leaked into the MCP child: {output:?}"
    );
    assert!(
        !output.content.contains("dummy-not-a-secret"),
        "dummy key leaked into MCP output: {output:?}"
    );
    manager.shutdown().await;

    // An explicit entry in the trusted server config may still pass the value.
    let mut explicit = stdio_config("ScrubExplicit", "normal", Some(temp.path()));
    explicit
        .env
        .insert(MOCK_SCRUB_ENV.to_owned(), "explicit-value".to_owned());
    let (manager, _info) = connected_manager(explicit, SMALL_TIMEOUT).await;
    let tools = manager.tools();
    let whereami = find_tool(&tools, "scrubexplicit_whereami");
    let output = whereami
        .execute(json!({}), &ctx)
        .await
        .expect("whereami should succeed");
    std::env::remove_var(MOCK_SCRUB_ENV);
    assert!(
        output.content.contains("api_key=explicit-value"),
        "explicit config.env should pass through: {output:?}"
    );
    manager.shutdown().await;
}
