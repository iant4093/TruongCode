//! Cassette replay tests for `AnthropicProvider`.
//!
//! Every scenario replays a JSONL cassette from `tests/cassettes/anthropic/` over a local
//! `tokio::net::TcpListener` mock HTTP server. No real network and no API keys are used; the
//! mock records each incoming HTTP request so tests can assert the exact wire payload.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use uuid::Uuid;

use opencode_core::message::{Message, MessagePart, Role, TokenUsage};
use opencode_core::provider::{
    CompletionRequest, PromptCacheBreakpoint, Provider, ProviderError, ProviderStream,
    ReasoningEffort, StreamChunk,
};
use opencode_core::tool::ToolDefinition;
use opencode_providers::anthropic::{AnthropicConfig, AnthropicProvider, RetryPolicy};

const API_KEY: &str = "test-api-key-not-real";
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
/// Split the SSE payload into small writes so frames arrive split across network reads.
const WRITE_CHUNK_BYTES: usize = 53;

// =============================================================================
// Cassette reader
// =============================================================================

#[derive(Debug, Clone, Deserialize)]
struct CassetteTurn {
    status: u16,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    sse_frames: Vec<String>,
}

fn cassette_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cassettes/anthropic")
}

fn load_cassette(name: &str) -> Vec<CassetteTurn> {
    let path = cassette_dir().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read cassette {}: {error}", path.display()));
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<CassetteTurn>(line).unwrap_or_else(|error| {
                panic!("invalid cassette line in {}: {error}", path.display())
            })
        })
        .collect()
}

// =============================================================================
// Local mock HTTP server
// =============================================================================

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

impl RecordedRequest {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("recorded request body should be JSON")
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    accept_task: JoinHandle<()>,
}

impl MockServer {
    async fn start(turns: Vec<CassetteTurn>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock listener");
        let address = listener.local_addr().expect("mock listener address");
        let queue = Arc::new(Mutex::new(VecDeque::from(turns)));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let accept_requests = Arc::clone(&requests);
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _peer)) = listener.accept().await else {
                    break;
                };
                let queue = Arc::clone(&queue);
                let requests = Arc::clone(&accept_requests);
                tokio::spawn(async move {
                    let _ = handle_connection(stream, queue, requests).await;
                });
            }
        });
        Self {
            base_url: format!("http://{address}"),
            requests,
            accept_task,
        }
    }

    fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    fn request_count(&self) -> usize {
        self.requests.lock().expect("requests lock").len()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    queue: Arc<Mutex<VecDeque<CassetteTurn>>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
) -> std::io::Result<()> {
    let Some(request) = read_recorded_request(&mut stream).await? else {
        return Ok(());
    };
    requests.lock().expect("requests lock").push(request);
    let turn = queue
        .lock()
        .expect("queue lock")
        .pop_front()
        .unwrap_or_else(|| CassetteTurn {
            status: 500,
            headers: HashMap::new(),
            sse_frames: vec![
                r#"{"type":"error","error":{"type":"test_error","message":"cassette exhausted"}}"#
                    .to_owned(),
            ],
        });
    write_turn(&mut stream, &turn).await?;
    let _ = stream.shutdown().await;
    Ok(())
}

async fn read_recorded_request(stream: &mut TcpStream) -> std::io::Result<Option<RecordedRequest>> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut scratch = [0u8; 2048];
    let header_end = loop {
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            break position + 4;
        }
        if buffer.len() > 256 * 1024 {
            return Ok(None);
        }
        let read = stream.read(&mut scratch).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&scratch[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut pieces = request_line.split_whitespace();
    let method = pieces.next().unwrap_or_default().to_owned();
    let path = pieces.next().unwrap_or_default().to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut scratch).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&scratch[..read]);
    }
    body.truncate(content_length);
    Ok(Some(RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        529 => "Overloaded",
        _ => "Status",
    }
}

async fn write_turn(stream: &mut TcpStream, turn: &CassetteTurn) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        turn.status,
        reason_phrase(turn.status)
    );
    let mut has_content_type = false;
    for (name, value) in &turn.headers {
        if name.eq_ignore_ascii_case("content-length") || name.eq_ignore_ascii_case("connection") {
            continue;
        }
        if name.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !has_content_type {
        let content_type = if turn.status == 200 {
            "text/event-stream"
        } else {
            "application/json"
        };
        head.push_str(&format!("content-type: {content_type}\r\n"));
    }
    head.push_str("connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;
    let payload = turn.sse_frames.concat();
    if turn.status == 200 {
        let bytes = payload.as_bytes();
        let mut offset = 0;
        while offset < bytes.len() {
            let end = (offset + WRITE_CHUNK_BYTES).min(bytes.len());
            stream.write_all(&bytes[offset..end]).await?;
            stream.flush().await?;
            offset = end;
            if offset < bytes.len() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    } else {
        // Non-2xx turns use `sse_frames` as raw response-body fragments.
        stream.write_all(payload.as_bytes()).await?;
        stream.flush().await?;
    }
    Ok(())
}

// =============================================================================
// Request / provider helpers
// =============================================================================

fn fast_retry_policy() -> RetryPolicy {
    RetryPolicy {
        max_retries: 3,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_millis(50),
    }
}

fn provider_for(server: &MockServer, api_key: &str) -> AnthropicProvider {
    AnthropicProvider::new(AnthropicConfig {
        base_url: server.base_url.clone(),
        api_key: api_key.to_owned(),
    })
    .with_retry_policy(fast_retry_policy())
}

fn request(model: &str, messages: Vec<Message>, max_tokens: u32) -> CompletionRequest {
    CompletionRequest {
        model_id: model.to_owned(),
        system_prompt: "You are a helpful assistant.".to_owned(),
        messages,
        tools: Vec::new(),
        max_tokens,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: Vec::new(),
    }
}

fn message(id: u128, role: Role, parts: Vec<MessagePart>) -> Message {
    Message {
        id: Uuid::from_u128(id),
        session_id: Uuid::from_u128(0x5e55_1000),
        role,
        parts,
        created_at: 1_700_000_000_000,
    }
}

fn user_message(id: u128, text: &str) -> Message {
    message(id, Role::User, vec![MessagePart::text(text)])
}

async fn collect(stream: ProviderStream) -> Vec<Result<StreamChunk, ProviderError>> {
    let mut stream = stream;
    let mut items = Vec::new();
    while let Some(item) = stream.next().await {
        items.push(item);
    }
    items
}

async fn collect_ok(stream: ProviderStream) -> Vec<StreamChunk> {
    collect(stream)
        .await
        .into_iter()
        .map(|item| item.unwrap_or_else(|error| panic!("unexpected stream error: {error}")))
        .collect()
}

async fn open_error(provider: &AnthropicProvider, request: CompletionRequest) -> ProviderError {
    match provider.stream(request).await {
        Ok(_) => panic!("expected the stream call to fail, but it opened a stream"),
        Err(error) => error,
    }
}

fn count_cache_controls(value: &Value) -> usize {
    match value {
        Value::Object(map) => {
            let own = usize::from(map.contains_key("cache_control"));
            own + map.values().map(count_cache_controls).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(count_cache_controls).sum(),
        _ => 0,
    }
}

fn sse_frame(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

// =============================================================================
// 1. Text streaming
// =============================================================================

#[tokio::test]
async fn text_streaming_reconstructs_text_and_usage() {
    let server = MockServer::start(load_cassette("text_stream.jsonl")).await;
    // A trailing slash on base_url must be trimmed before appending /v1/messages.
    let provider = AnthropicProvider::new(AnthropicConfig {
        base_url: format!("{}/", server.base_url),
        api_key: API_KEY.to_owned(),
    })
    .with_retry_policy(fast_retry_policy());
    assert_eq!(provider.name(), "anthropic");

    let req = request(
        "claude-sonnet-4-5",
        vec![user_message(1, "Say hello.")],
        1024,
    );
    let chunks = collect_ok(provider.stream(req).await.expect("stream opens")).await;

    let text: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello, world!");
    assert_eq!(
        chunks,
        vec![
            StreamChunk::TextDelta("Hello".to_owned()),
            StreamChunk::TextDelta(", ".to_owned()),
            StreamChunk::TextDelta("world!".to_owned()),
            StreamChunk::Usage(TokenUsage {
                input_tokens: 25,
                output_tokens: 15,
                cache_read_tokens: 5,
                cache_write_tokens: 10,
            }),
            StreamChunk::Done {
                stop_reason: "end_turn".to_owned(),
            },
        ]
    );
    assert!(matches!(chunks.last(), Some(StreamChunk::Done { .. })));

    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let recorded = &requests[0];
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.path, "/v1/messages");
    assert_eq!(recorded.header("x-api-key"), Some(API_KEY));
    assert_eq!(recorded.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(recorded.header("content-type"), Some("application/json"));
    assert_eq!(recorded.header("accept"), Some("text/event-stream"));
    assert_eq!(recorded.header("anthropic-beta"), None);

    let body = recorded.json();
    assert_eq!(body["model"], "claude-sonnet-4-5");
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_tokens"], 1024);
    assert!(body.get("temperature").is_none());
    assert!(body.get("thinking").is_none());
    assert!(body.get("tools").is_none());
    assert_eq!(
        body["system"],
        json!([{"type": "text", "text": "You are a helpful assistant."}])
    );
    assert_eq!(
        body["messages"],
        json!([{"role": "user", "content": [{"type": "text", "text": "Say hello."}]}])
    );
    assert_eq!(count_cache_controls(&body), 0);
}

// =============================================================================
// 2. Tool use streaming
// =============================================================================

#[tokio::test]
async fn tool_use_streaming_assembles_fragmented_arguments() {
    let server = MockServer::start(load_cassette("tool_use_stream.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let mut req = request(
        "claude-sonnet-4-5",
        vec![user_message(1, "Read src/main.rs")],
        2048,
    );
    req.temperature = Some(0.25);
    req.tools = vec![ToolDefinition::new(
        "read",
        "Read a file from disk",
        json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"]
        }),
    )];

    let chunks = collect_ok(provider.stream(req).await.expect("stream opens")).await;
    let starts: Vec<&StreamChunk> = chunks
        .iter()
        .filter(|chunk| matches!(chunk, StreamChunk::ToolCallStart { .. }))
        .collect();
    assert_eq!(starts.len(), 1, "exactly one ToolCallStart expected");
    assert_eq!(
        starts[0],
        &StreamChunk::ToolCallStart {
            call_id: "toolu_01Read".to_owned(),
            name: "read".to_owned(),
        }
    );

    let mut arguments = String::new();
    for chunk in &chunks {
        if let StreamChunk::ToolCallArgsDelta { call_id, delta } = chunk {
            assert_eq!(call_id, "toolu_01Read");
            arguments.push_str(delta);
        }
    }
    assert_eq!(arguments, r#"{"path":"src/main.rs"}"#);
    let parsed: Value =
        serde_json::from_str(&arguments).expect("concatenated tool arguments must be JSON");
    assert_eq!(parsed, json!({"path": "src/main.rs"}));
    assert_eq!(
        chunks.last(),
        Some(&StreamChunk::Done {
            stop_reason: "tool_use".to_owned(),
        })
    );
    assert_eq!(
        chunks[chunks.len() - 2],
        StreamChunk::Usage(TokenUsage {
            input_tokens: 30,
            output_tokens: 22,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        })
    );

    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json();
    assert_eq!(body["temperature"], 0.25);
    assert_eq!(body["max_tokens"], 2048);
    assert_eq!(
        body["tools"],
        json!([{
            "name": "read",
            "description": "Read a file from disk",
            "input_schema": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }])
    );
}

// =============================================================================
// 3. Extended thinking + signature replay
// =============================================================================

#[tokio::test]
async fn adaptive_thinking_streams_with_summarized_effort_and_respects_default_on_replay() {
    let server = MockServer::start(load_cassette("thinking_signature_replay.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    // An adaptive request does not require a 1024-token manual budget.
    let mut req = request(
        "claude-opus-5-5",
        vec![user_message(1, "Think then answer.")],
        512,
    );
    req.reasoning_effort = Some(ReasoningEffort::XHigh);
    req.temperature = Some(0.25);
    let chunks = collect_ok(provider.stream(req.clone()).await.expect("first stream")).await;
    let mut summary = String::new();
    let mut signature = String::new();
    for chunk in chunks {
        match chunk {
            StreamChunk::ReasoningDelta(delta) => summary.push_str(&delta),
            StreamChunk::ReasoningSignature(delta) => signature.push_str(&delta),
            _ => {}
        }
    }
    assert_eq!(summary, "Let me think step by step.");
    assert_eq!(signature, "  Sig+/=EXACT==  ");
    req.reasoning_effort = None;
    req.messages.extend([
        message(
            2,
            Role::Assistant,
            vec![
                MessagePart::reasoning(summary.clone(), Some(signature.clone())),
                MessagePart::text("The answer is 42."),
            ],
        ),
        user_message(3, "Thanks"),
    ]);
    let chunks = collect_ok(provider.stream(req).await.expect("replay stream")).await;
    assert!(matches!(chunks.last(), Some(StreamChunk::Done { .. })));
    let recorded = server.recorded_requests();
    assert_eq!(recorded.len(), 2);
    for request in &recorded {
        assert_eq!(request.path, "/v1/messages");
        assert_eq!(request.header("anthropic-beta"), None);
        let body = request.json();
        assert_eq!(body["stream"], true);
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["max_tokens"], 512);
        for field in ["temperature", "service_tier", "speed"] {
            assert!(body.get(field).is_none(), "{field}");
        }
    }
    let first = recorded[0].json();
    assert_eq!(
        first["thinking"],
        json!({"type":"adaptive","display":"summarized"})
    );
    assert_eq!(first["output_config"], json!({"effort":"xhigh"}));
    let second = recorded[1].json();
    assert!(second.get("thinking").is_none());
    assert!(second.get("output_config").is_none());
    assert_eq!(
        second["messages"][1]["content"][0],
        json!({
            "type":"thinking", "thinking":summary, "signature":signature
        })
    );
}

#[tokio::test]
async fn adjacent_signed_blocks_keep_separate_signatures_and_adaptive_replay_order() {
    let blocks = [
        (
            json!({"type":"text","text":"First "}),
            vec![json!({"type":"text_delta","text":"step."})],
        ),
        (
            json!({"type":"thinking","thinking":"A"}),
            vec![
                json!({"type":"thinking_delta","thinking":"B"}),
                json!({"type":"signature_delta","signature":" Sig"}),
                json!({"type":"signature_delta","signature":"A "}),
            ],
        ),
        (
            json!({"type":"thinking","thinking":"","signature":"Sig"}),
            vec![json!({"type":"signature_delta","signature":"B"})],
        ),
        (
            json!({"type":"thinking","thinking":""}),
            vec![
                json!({"type":"thinking_delta","thinking":"C"}),
                json!({"type":"signature_delta","signature":"SigC"}),
            ],
        ),
        (
            json!({"type":"tool_use","id":"tool_1","name":"read","input":{"path":"f"}}),
            vec![],
        ),
        (
            json!({"type":"thinking","thinking":"","signature":"SigD"}),
            vec![],
        ),
        (
            json!({"type":"text","text":""}),
            vec![json!({"type":"text_delta","text":"Next."})],
        ),
        (
            json!({"type":"thinking","thinking":"E","signature":"SigE"}),
            vec![],
        ),
    ];
    let mut sse_frames = Vec::new();
    for (index, (block, deltas)) in blocks.into_iter().enumerate() {
        sse_frames.push(sse_frame(
            "content_block_start",
            json!({"index":index,"content_block":block}),
        ));
        for delta in deltas {
            sse_frames.push(sse_frame(
                "content_block_delta",
                json!({"index":index,"delta":delta}),
            ));
        }
        sse_frames.push(sse_frame("content_block_stop", json!({"index":index})));
    }
    sse_frames.push(sse_frame(
        "message_delta",
        json!({"delta":{"stop_reason":"tool_use"}}),
    ));
    sse_frames.push(sse_frame("message_stop", json!({})));
    let mut turns = vec![CassetteTurn {
        status: 200,
        headers: HashMap::new(),
        sse_frames,
    }];
    turns.extend(load_cassette("text_stream.jsonl"));
    let server = MockServer::start(turns).await;
    let provider = provider_for(&server, API_KEY);
    let mut req = request("claude-sonnet-5-5", vec![user_message(1, "Check f")], 8_192);
    req.reasoning_effort = Some(ReasoningEffort::High);
    req.tools.push(ToolDefinition::new(
        "read",
        "Read a file",
        json!({"type":"object"}),
    ));
    let chunks = collect_ok(provider.stream(req.clone()).await.expect("signed stream")).await;
    assert_eq!(
        chunks,
        vec![
            StreamChunk::TextDelta("First ".into()),
            StreamChunk::TextDelta("step.".into()),
            StreamChunk::ReasoningDelta("A".into()),
            StreamChunk::ReasoningDelta("B".into()),
            StreamChunk::ReasoningSignature(" Sig".into()),
            StreamChunk::ReasoningSignature("A ".into()),
            StreamChunk::ReasoningBoundary,
            StreamChunk::ReasoningSignature("Sig".into()),
            StreamChunk::ReasoningSignature("B".into()),
            StreamChunk::ReasoningBoundary,
            StreamChunk::ReasoningDelta("C".into()),
            StreamChunk::ReasoningSignature("SigC".into()),
            StreamChunk::ToolCallStart {
                call_id: "tool_1".into(),
                name: "read".into()
            },
            StreamChunk::ToolCallArgsDelta {
                call_id: "tool_1".into(),
                delta: r#"{"path":"f"}"#.into()
            },
            StreamChunk::ReasoningSignature("SigD".into()),
            StreamChunk::TextDelta("Next.".into()),
            StreamChunk::ReasoningDelta("E".into()),
            StreamChunk::ReasoningSignature("SigE".into()),
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::Done {
                stop_reason: "tool_use".into()
            },
        ]
    );

    req.messages.extend([
        message(
            2,
            Role::Assistant,
            vec![
                MessagePart::text("First step."),
                MessagePart::reasoning("AB", Some(" SigA ".into())),
                MessagePart::reasoning("", Some("SigB".into())),
                MessagePart::reasoning("C", Some("SigC".into())),
                MessagePart::tool_call("tool_1", "read", json!({"path":"f"})),
                MessagePart::reasoning("", Some("SigD".into())),
                MessagePart::text("Next."),
                MessagePart::reasoning("E", Some("SigE".into())),
            ],
        ),
        message(
            3,
            Role::Tool,
            vec![MessagePart::tool_result(
                "tool_1", "read", "ok", false, false,
            )],
        ),
    ]);
    collect_ok(provider.stream(req).await.expect("replay signed stream")).await;
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].json()["messages"][1]["content"],
        json!([
            {"type":"text","text":"First step."},
            {"type":"thinking","thinking":"AB","signature":" SigA "},
            {"type":"thinking","thinking":"","signature":"SigB"},
            {"type":"thinking","thinking":"C","signature":"SigC"},
            {"type":"tool_use","id":"tool_1","name":"read","input":{"path":"f"}},
            {"type":"thinking","thinking":"","signature":"SigD"},
            {"type":"text","text":"Next."},
            {"type":"thinking","thinking":"E","signature":"SigE"},
        ])
    );
}

#[tokio::test]
async fn extended_thinking_and_signature_replay_are_verbatim() {
    let server = MockServer::start(load_cassette("thinking_signature_replay.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    // Leading/trailing spaces and base64 punctuation must survive untouched.
    let signature = "  Sig+/=EXACT==  ";

    // Turn 1: request thinking; stream thinking deltas, signature fragments and text.
    let mut first = request(
        "claude-sonnet-4-5",
        vec![user_message(1, "Think then answer.")],
        8192,
    );
    first.reasoning_effort = Some(ReasoningEffort::Medium);
    let chunks = collect_ok(provider.stream(first).await.expect("first stream opens")).await;

    let reasoning: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::ReasoningDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "Let me think step by step.");
    let streamed_signature: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::ReasoningSignature(fragment) => Some(fragment.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(streamed_signature, signature);
    assert_eq!(
        chunks,
        vec![
            StreamChunk::ReasoningDelta("Let me think".to_owned()),
            StreamChunk::ReasoningDelta(" step by step.".to_owned()),
            StreamChunk::ReasoningSignature("  Sig+/=".to_owned()),
            StreamChunk::ReasoningSignature("EXACT==  ".to_owned()),
            StreamChunk::TextDelta("The answer is 42.".to_owned()),
            StreamChunk::Usage(TokenUsage {
                input_tokens: 40,
                output_tokens: 18,
                cache_read_tokens: 8,
                cache_write_tokens: 12,
            }),
            StreamChunk::Done {
                stop_reason: "end_turn".to_owned(),
            },
        ]
    );

    // Turn 2: replay the signed thinking block; canonical parts store text before reasoning,
    // but the wire message must put the thinking block first with the exact same signature.
    let replay_messages = vec![
        user_message(1, "Think then answer."),
        message(
            2,
            Role::Assistant,
            vec![
                MessagePart::text("The answer is 42."),
                MessagePart::reasoning(
                    "Let me think step by step.",
                    Some(streamed_signature.clone()),
                ),
            ],
        ),
        user_message(3, "Thanks"),
    ];
    let mut second = request("claude-sonnet-4-5", replay_messages, 8192);
    second.reasoning_effort = Some(ReasoningEffort::Medium);
    let chunks = collect_ok(provider.stream(second).await.expect("second stream opens")).await;
    assert_eq!(
        chunks.last(),
        Some(&StreamChunk::Done {
            stop_reason: "end_turn".to_owned(),
        })
    );

    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2);
    for recorded in &requests {
        let beta = recorded.header("anthropic-beta").unwrap_or_default();
        assert!(
            beta.contains(INTERLEAVED_THINKING_BETA),
            "missing thinking beta header: {beta:?}"
        );
        let body = recorded.json();
        assert_eq!(body["thinking"]["type"], "enabled");
        let budget = body["thinking"]["budget_tokens"]
            .as_u64()
            .expect("thinking budget");
        let max_tokens = body["max_tokens"].as_u64().expect("max tokens");
        assert!(budget >= 1024);
        assert!(
            budget < max_tokens,
            "budget {budget} must be below {max_tokens}"
        );
    }
    assert_eq!(requests[0].json()["thinking"]["budget_tokens"], 4096);

    let second_body = requests[1].json();
    assert_eq!(
        second_body["messages"][1],
        json!({
            "role": "assistant",
            "content": [
                {"type": "thinking", "thinking": "Let me think step by step.", "signature": signature},
                {"type": "text", "text": "The answer is 42."}
            ]
        })
    );
    let replayed = second_body["messages"][1]["content"][0]["signature"]
        .as_str()
        .expect("replayed signature");
    assert_eq!(replayed, signature);
    assert_eq!(replayed.len(), 17);
    assert!(requests[1].body.contains(signature));
}

// =============================================================================
// 4. Prompt cache breakpoints
// =============================================================================

#[tokio::test]
async fn prompt_cache_breakpoints_are_applied_exactly_where_requested() {
    let server = MockServer::start(load_cassette("cache_breakpoints.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let tools = vec![
        ToolDefinition::new("read", "Read a file", json!({"type": "object"})),
        ToolDefinition::new("edit", "Edit a file", json!({"type": "object"})),
        ToolDefinition::new("write", "Write a file", json!({"type": "object"})),
    ];

    let mut full = request(
        "claude-sonnet-4-5",
        vec![
            user_message(1, "earlier user"),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::text("earlier assistant")],
            ),
            message(
                3,
                Role::User,
                vec![
                    MessagePart::step_meta("claude-sonnet-4-5", 10, 20, 0, 0, 0.01),
                    MessagePart::text("recent user"),
                ],
            ),
            message(
                4,
                Role::Assistant,
                vec![MessagePart::text("recent assistant")],
            ),
        ],
        2048,
    );
    full.system_prompt = "You are a caching test.".to_owned();
    full.tools = tools.clone();
    full.prompt_cache_breakpoints = vec![
        PromptCacheBreakpoint::SystemPrompt,
        PromptCacheBreakpoint::Tool { index: 2 },
        PromptCacheBreakpoint::Message {
            message_id: Uuid::from_u128(3),
            part_index: 1,
        },
        PromptCacheBreakpoint::Message {
            message_id: Uuid::from_u128(4),
            part_index: 0,
        },
    ];
    collect_ok(provider.stream(full).await.expect("full stream opens")).await;

    // Invalid indices and unknown message ids are ignored, never a panic.
    let mut invalid = request("claude-sonnet-4-5", vec![user_message(10, "hello")], 1024);
    invalid.tools = tools.clone();
    invalid.prompt_cache_breakpoints = vec![
        PromptCacheBreakpoint::Tool { index: 99 },
        PromptCacheBreakpoint::Message {
            message_id: Uuid::from_u128(404),
            part_index: 0,
        },
        PromptCacheBreakpoint::Message {
            message_id: Uuid::from_u128(10),
            part_index: 9,
        },
    ];
    collect_ok(
        provider
            .stream(invalid)
            .await
            .expect("invalid stream opens"),
    )
    .await;

    // An empty breakpoint list adds no markers.
    let empty = request(
        "claude-sonnet-4-5",
        vec![user_message(11, "hello again")],
        1024,
    );
    collect_ok(provider.stream(empty).await.expect("empty stream opens")).await;

    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 3);

    let body = requests[0].json();
    assert_eq!(
        body["system"],
        json!([{
            "type": "text",
            "text": "You are a caching test.",
            "cache_control": {"type": "ephemeral"}
        }])
    );
    let wire_tools = body["tools"].as_array().expect("tools array");
    assert_eq!(wire_tools.len(), 3);
    assert!(wire_tools[0].get("cache_control").is_none());
    assert!(wire_tools[1].get("cache_control").is_none());
    assert_eq!(wire_tools[2]["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(
        body["messages"],
        json!([
            {"role": "user", "content": [{"type": "text", "text": "earlier user"}]},
            {"role": "assistant", "content": [{"type": "text", "text": "earlier assistant"}]},
            {"role": "user", "content": [{
                "type": "text",
                "text": "recent user",
                "cache_control": {"type": "ephemeral"}
            }]},
            {"role": "assistant", "content": [{
                "type": "text",
                "text": "recent assistant",
                "cache_control": {"type": "ephemeral"}
            }]}
        ])
    );
    assert_eq!(
        count_cache_controls(&body),
        4,
        "exactly four markers requested"
    );

    let invalid_body = requests[1].json();
    assert_eq!(count_cache_controls(&invalid_body), 0);
    assert!(
        invalid_body["system"]
            .as_array()
            .is_some_and(|blocks| blocks
                .iter()
                .all(|block| block.get("cache_control").is_none())),
        "invalid breakpoints must not mark the system prompt"
    );
    let empty_body = requests[2].json();
    assert_eq!(count_cache_controls(&empty_body), 0);
}

// =============================================================================
// 5. Adjacent same-role merge
// =============================================================================

#[tokio::test]
async fn resumed_foreign_tool_ids_are_anthropic_safe_without_shortening_or_rewriting_payloads() {
    let server = MockServer::start(load_cassette("same_role_merge.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let id = format!("functions.lookup:1|{}", "x".repeat(64));
    let safe = format!("functions_lookup_1_{}", "x".repeat(64));
    let messages = vec![
        user_message(1, "start"),
        message(
            2,
            Role::Assistant,
            vec![
                MessagePart::reasoning("signed", Some("sig.Δ".into())),
                MessagePart::tool_call(id.clone(), "read", json!({"path":id})),
                MessagePart::tool_call("prefix.猫✨-z", "read", json!({})),
            ],
        ),
        message(
            3,
            Role::User,
            vec![
                MessagePart::tool_result("prefix.猫✨-z", "read", "first", false, false),
                MessagePart::tool_result(id.clone(), "read", id.clone(), false, false),
            ],
        ),
    ];
    let chunks = collect_ok(
        provider
            .stream(request("claude-sonnet-4-5", messages, 1024))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(chunks[0], StreamChunk::TextDelta("merged-ok".into()));
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json();
    let assistant = &body["messages"][1]["content"];
    let results = &body["messages"][2]["content"];
    assert_eq!(assistant[0]["signature"], "sig.Δ");
    assert_eq!(assistant[1]["id"], safe);
    assert_eq!(assistant[1]["input"]["path"], id);
    assert_eq!(assistant[2]["id"], "prefix___-z");
    assert_eq!(results[0]["tool_use_id"], "prefix___-z");
    assert_eq!(results[1]["tool_use_id"], safe);
    assert_eq!(results[1]["content"], id);
}

#[tokio::test]
async fn adjacent_same_role_messages_merge_into_alternating_wire_messages() {
    let server = MockServer::start(load_cassette("same_role_merge.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let messages = vec![
        message(
            1,
            Role::User,
            vec![
                MessagePart::compaction("Summary of earlier work.", Uuid::from_u128(7)),
                MessagePart::text("hello"),
            ],
        ),
        user_message(2, "world"),
        message(
            3,
            Role::Assistant,
            vec![
                MessagePart::text("hi"),
                MessagePart::step_meta("claude-sonnet-4-5", 5, 6, 0, 0, 0.0),
                MessagePart::tool_call("toolu_1", "read", json!({"path": "a.txt"})),
                MessagePart::tool_call("toolu_2", "grep", json!({"pattern": "x"})),
            ],
        ),
        message(
            4,
            Role::Tool,
            vec![MessagePart::tool_result(
                "toolu_1",
                "read",
                "content-a",
                false,
                false,
            )],
        ),
        message(
            5,
            Role::Tool,
            vec![MessagePart::tool_result(
                "toolu_2",
                "grep",
                "no matches",
                true,
                false,
            )],
        ),
        user_message(6, "thanks"),
        message(7, Role::Assistant, vec![MessagePart::text("ok")]),
        message(8, Role::Assistant, vec![MessagePart::text("bye")]),
    ];

    let chunks = collect_ok(
        provider
            .stream(request("claude-sonnet-4-5", messages, 1024))
            .await
            .expect("stream opens"),
    )
    .await;
    assert_eq!(chunks[0], StreamChunk::TextDelta("merged-ok".to_owned()));
    assert_eq!(
        chunks.last(),
        Some(&StreamChunk::Done {
            stop_reason: "end_turn".to_owned(),
        })
    );

    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json();
    assert_eq!(
        body["messages"],
        json!([
            {"role": "user", "content": [
                {"type": "text", "text": "Summary of earlier work."},
                {"type": "text", "text": "hello"},
                {"type": "text", "text": "world"}
            ]},
            {"role": "assistant", "content": [
                {"type": "text", "text": "hi"},
                {"type": "tool_use", "id": "toolu_1", "name": "read", "input": {"path": "a.txt"}},
                {"type": "tool_use", "id": "toolu_2", "name": "grep", "input": {"pattern": "x"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "content-a", "is_error": false},
                {"type": "tool_result", "tool_use_id": "toolu_2", "content": "no matches", "is_error": true},
                {"type": "text", "text": "thanks"}
            ]},
            {"role": "assistant", "content": [
                {"type": "text", "text": "ok"},
                {"type": "text", "text": "bye"}
            ]}
        ])
    );
    let roles: Vec<&str> = body["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .filter_map(|wire_message| wire_message["role"].as_str())
        .collect();
    assert_eq!(roles, vec!["user", "assistant", "user", "assistant"]);
    assert!(!requests[0].body.contains("step_meta"));
}

// =============================================================================
// 6. Retries and errors
// =============================================================================

#[tokio::test]
async fn observed_anthropic_retries_respect_backoff_floor_and_server_ceiling() {
    let mut turns = [("99", 429), ("0", 503), ("7.2", 529)]
        .map(|(hint, status)| CassetteTurn {
            status,
            headers: HashMap::from([("retry-after-ms".into(), hint.into())]),
            sse_frames: vec!["PRIVATE".into()],
        })
        .to_vec();
    turns.push(load_cassette("retry_429_then_ok.jsonl").pop().unwrap());
    let server = MockServer::start(turns).await;
    let client = provider_for(&server, API_KEY).with_retry_policy(RetryPolicy {
        max_retries: 3,
        base_delay: Duration::from_millis(5),
        max_delay: Duration::from_millis(5),
        max_retry_after: Duration::from_millis(12),
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let stream = client
        .stream_observed(
            request("claude-sonnet-4-5", vec![user_message(1, "hello")], 256),
            false,
            Arc::new(move |attempt, delay, status| tx.send((attempt, delay, status)).unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        vec![
            (1, Duration::from_millis(12), Some(429)),
            (2, Duration::from_millis(5), Some(503)),
            (3, Duration::from_millis(8), Some(529)),
        ]
    );
    // No observer survives inside the response stream.
    assert_eq!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    );
    let chunks = collect_ok(stream).await;
    assert_eq!(chunks[0], StreamChunk::TextDelta("recovered".into()));
    assert!(matches!(chunks.last(), Some(StreamChunk::Done { .. })));
    assert_eq!(server.request_count(), 4);
}

#[tokio::test]
async fn retry_after_429_then_success_uses_two_attempts() {
    let server = MockServer::start(load_cassette("retry_429_then_ok.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let chunks = collect_ok(
        provider
            .stream(request(
                "claude-sonnet-4-5",
                vec![user_message(1, "hello")],
                256,
            ))
            .await
            .expect("retry should succeed"),
    )
    .await;
    assert_eq!(chunks[0], StreamChunk::TextDelta("recovered".to_owned()));
    assert!(matches!(chunks.last(), Some(StreamChunk::Done { .. })));

    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2, "429 then 200 must use two attempts");
    assert_eq!(
        requests[0].body, requests[1].body,
        "retry must resend the same body"
    );
    assert_eq!(requests[0].path, "/v1/messages");
    assert_eq!(requests[1].path, "/v1/messages");
    assert_eq!(requests[0].header("x-api-key"), Some(API_KEY));
    assert_eq!(requests[1].header("x-api-key"), Some(API_KEY));
}

fn limit_error(code: &str) -> Value {
    json!({
        "type":"error",
        "error":{
            "type":"rate_limit_error",
            "message":"PRIVATE reached a limit",
            "details":{"error_code":code},
        }
    })
}

#[tokio::test]
async fn anthropic_spending_limits_refuse_replay_even_with_a_zero_retry_hint() {
    for code in [
        "contract_spend_limit_reached",
        "enforced_spend_limit_reached",
    ] {
        let turn = CassetteTurn {
            status: 429,
            headers: HashMap::from([("retry-after-ms".into(), "0".into())]),
            sse_frames: vec![limit_error(code).to_string()],
        };
        let mut requests = private_attachment_requests();
        requests.push(request("claude", vec![user_message(1, "test")], 256));
        let count = requests.len();
        let server = MockServer::start(vec![turn; count]).await;
        let provider = provider_for(&server, API_KEY);
        for req in requests {
            let error = open_error(&provider, req).await;
            assert!(!error.is_retryable());
            assert!(
                error.to_string().contains("spending limit reached"),
                "{error:?}"
            );
            assert!(!error.to_string().contains("PRIVATE"));
        }
        assert_eq!(server.request_count(), count);
    }

    let mut turns = load_cassette("retry_429_then_ok.jsonl");
    turns[0].sse_frames = vec![limit_error("ramp_limit_exceeded").to_string()];
    let server = MockServer::start(turns).await;
    let provider = provider_for(&server, API_KEY);
    let stream = provider
        .stream(request("claude", vec![user_message(1, "test")], 256))
        .await
        .unwrap();
    assert!(matches!(
        collect_ok(stream).await.last(),
        Some(StreamChunk::Done { .. })
    ));
    assert_eq!(server.request_count(), 2);
}

#[tokio::test]
async fn anthropic_spending_stream_error_preserves_usage_without_echoing_details() {
    let mut event = limit_error("enforced_spend_limit_reached");
    event["usage"] = json!({"input_tokens":9, "output_tokens":5});
    let turn = CassetteTurn {
        status: 200,
        headers: HashMap::new(),
        sse_frames: vec![format!("event: error\ndata: {event}\n\n")],
    };
    let mut requests = private_attachment_requests();
    requests.push(request("claude", vec![user_message(1, "test")], 256));
    let count = requests.len();
    let server = MockServer::start(vec![turn; count]).await;
    let provider = provider_for(&server, API_KEY);
    for req in requests {
        let items = collect(provider.stream(req).await.unwrap()).await;
        assert!(
            matches!(items.as_slice(),[Ok(StreamChunk::Usage(u)),Err(ProviderError::Stream{message})]
            if u.input_tokens==9 && u.output_tokens==5 && message.contains("spending limit reached")),
            "{items:?}"
        );
        assert!(!format!("{items:?}").contains("PRIVATE"));
    }
    assert_eq!(server.request_count(), count);
}

#[tokio::test]
async fn rate_limited_requests_stop_after_three_retries() {
    let server = MockServer::start(load_cassette("retry_429_exhausted.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let error = open_error(
        &provider,
        request("claude-sonnet-4-5", vec![user_message(1, "hello")], 256),
    )
    .await;
    match &error {
        ProviderError::RateLimited {
            message,
            retry_after,
        } => {
            assert!(message.contains("too many requests"), "message: {message}");
            assert_eq!(*retry_after, Some(Duration::ZERO));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    assert_eq!(
        server.request_count(),
        4,
        "3 retries means 4 attempts total"
    );
}

#[tokio::test]
async fn retryable_http_statuses_are_retried_then_succeed() {
    let server = MockServer::start(load_cassette("retry_statuses_then_ok.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    for status in [500u16, 502, 503, 529] {
        let chunks = collect_ok(
            provider
                .stream(request(
                    "claude-sonnet-4-5",
                    vec![user_message(1, "hello")],
                    256,
                ))
                .await
                .unwrap_or_else(|error| panic!("status {status} should be retried: {error}")),
        )
        .await;
        assert_eq!(chunks[0], StreamChunk::TextDelta(format!("ok-{status}")));
        assert!(matches!(chunks.last(), Some(StreamChunk::Done { .. })));
    }
    assert_eq!(
        server.request_count(),
        8,
        "each retryable status costs one retry plus one success"
    );
}

#[tokio::test]
async fn http_400_is_not_retried() {
    let server = MockServer::start(load_cassette("http_400.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let error = open_error(
        &provider,
        request("claude-sonnet-4-5", vec![user_message(1, "hello")], 256),
    )
    .await;
    match &error {
        ProviderError::Http {
            status,
            message,
            retry_after,
        } => {
            assert_eq!(*status, 400);
            assert!(
                message.contains("invalid_request_error"),
                "message should include the error type: {message}"
            );
            assert!(
                message.contains("At least one message is required"),
                "message should include the bounded body excerpt: {message}"
            );
            assert_eq!(*retry_after, None);
        }
        other => panic!("expected Http, got {other:?}"),
    }
    assert!(!error.to_string().contains(API_KEY));
    assert_eq!(server.request_count(), 1, "400 must not be retried");
}

#[tokio::test]
async fn auth_errors_are_not_retried_and_never_leak_the_api_key() {
    let secret = "test-secret-key-123";
    let server = MockServer::start(load_cassette("http_auth_errors.jsonl")).await;
    let provider = provider_for(&server, secret);
    for status in [401u16, 403] {
        let error = open_error(
            &provider,
            request("claude-sonnet-4-5", vec![user_message(1, "hello")], 256),
        )
        .await;
        match &error {
            ProviderError::Auth { message } => {
                assert!(
                    message.contains(&format!("HTTP {status}")),
                    "message: {message}"
                );
                assert!(message.contains("[redacted]"), "message: {message}");
                assert!(
                    !message.contains(secret),
                    "api key leaked in message: {message}"
                );
            }
            other => panic!("expected Auth, got {other:?}"),
        }
        assert!(!error.to_string().contains(secret));
    }
    assert_eq!(
        server.request_count(),
        2,
        "401 and 403 must each be attempted exactly once"
    );
}

#[tokio::test]
async fn mid_stream_error_is_surfaced_without_retrying_or_faking_done() {
    let server = MockServer::start(load_cassette("mid_stream_error.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let items = collect(
        provider
            .stream(request(
                "claude-sonnet-4-5",
                vec![user_message(1, "hello")],
                256,
            ))
            .await
            .expect("stream opens"),
    )
    .await;
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0].as_ref().expect("first item is a text delta"),
        &StreamChunk::TextDelta("partial".to_owned())
    );
    match items[1].as_ref().expect_err("second item must be an error") {
        ProviderError::Stream { message } => {
            assert!(message.contains("overloaded_error"), "message: {message}");
            assert!(message.contains("Overloaded"), "message: {message}");
        }
        other => panic!("expected Stream error, got {other:?}"),
    }
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Ok(StreamChunk::Done { .. }))),
        "must not fake Done after a mid-stream error"
    );
    assert_eq!(
        server.request_count(),
        1,
        "must not retry after a chunk has been yielded"
    );
}

#[tokio::test]
async fn prefix_rejections_on_relays_and_open_streams_never_resubmit_signed_history() {
    let rejection = json!({"type":"error","error":{
        "type":"invalid_request_error",
        "message":"messages.1.content.0: The block is bound to a different conversation. PRIVATE-SIGNATURE"
    }});
    let server = MockServer::start(vec![
        CassetteTurn {status:400,headers:HashMap::new(),sse_frames:vec![rejection.to_string()]},
        CassetteTurn {status:200,headers:HashMap::new(),sse_frames:vec![
            sse_frame("content_block_start",json!({"index":0,"content_block":{"type":"text","text":"partial"}})),
            sse_frame("error",json!({"type":"error","error":rejection["error"],"usage":{"input_tokens":7,"output_tokens":2}})),
            sse_frame("message_stop",json!({"type":"message_stop"}))
        ]}
    ]).await;
    let provider = provider_for(&server, API_KEY)
        .with_provider_id("anthropic")
        .with_thinking_titles(true);
    let mut req = request(
        "claude-sonnet-5-5",
        vec![
            user_message(1, "start"),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("prior", Some("PRIVATE-SIGNATURE".into())),
                    MessagePart::text("ready"),
                ],
            ),
            user_message(3, "next"),
        ],
        8192,
    );
    req.reasoning_effort = Some(ReasoningEffort::High);
    let first = open_error(&provider, req.clone()).await;
    assert!(matches!(first, ProviderError::Http { status: 400, .. }));
    assert!(!format!("{first:?}").contains("PRIVATE-SIGNATURE"));
    assert_eq!(server.request_count(), 1);
    let items = collect(provider.stream(req).await.unwrap()).await;
    assert!(
        matches!(items.as_slice(), [
        Ok(StreamChunk::TextDelta(partial)),
        Ok(StreamChunk::Usage(usage)),
        Err(ProviderError::Stream {..}),
    ] if partial == "partial" && usage.input_tokens == 7 && usage.output_tokens == 2),
        "{items:?}"
    );
    assert!(!format!("{items:?}").contains("PRIVATE-SIGNATURE"));
    assert_eq!(server.request_count(), 2);
    for sent in server.recorded_requests() {
        assert_eq!(sent.header("anthropic-beta"), None);
        assert_eq!(
            sent.json()["thinking"],
            json!({"type":"adaptive","display":"summarized"})
        );
        assert_eq!(
            sent.json()["messages"][1]["content"][0]["signature"],
            "PRIVATE-SIGNATURE"
        );
    }
}

#[tokio::test]
async fn switching_to_anthropic_cannot_trigger_a_responses_repair() {
    use opencode_core::agent::{
        AgentError, AgentRunner, AgentRunnerConfig, InMemoryMessageStore, MessageStore,
    };
    use opencode_core::{ModelSpec, ProviderReplay};

    const CODE: &str = "invalid_encrypted_content";
    let mut repeated = Vec::new();
    for (name, status, body, header) in [
        ("plaintext", 400, format!(" \n{CODE}\t"), None),
        (
            "message",
            422,
            json!({"error":{"message":CODE}}).to_string(),
            Some(("retry-after", "30")),
        ),
        (
            "type",
            400,
            json!({"error":{"type":CODE}}).to_string(),
            Some(("x-should-retry", "false")),
        ),
    ] {
        let mut turns = vec![CassetteTurn {
            status,
            headers: header
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
            sse_frames: vec![body],
        }];
        turns.extend(load_cassette("tool_use_stream.jsonl"));
        turns.extend(load_cassette("text_stream.jsonl"));
        let server = MockServer::start(turns).await;
        let session = Uuid::new_v4();
        let store = Arc::new(InMemoryMessageStore::new());
        let prior = [
            Message::text(session, Role::User, "Read the file", 1),
            Message::new(
                session,
                Role::Assistant,
                vec![
                    MessagePart::text("Reading now"),
                    MessagePart::tool_call("old", "read", json!({"path":"src/main.rs"})),
                    MessagePart::ProviderReplay(ProviderReplay {
                        provider: "openai_responses".into(),
                        data: json!({"encrypted_content":"private-proof"}),
                    }),
                ],
                2,
            ),
            Message::new(
                session,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "old",
                    "read",
                    "old result",
                    false,
                    false,
                )],
                3,
            ),
        ];
        for message in &prior {
            store.save_message(message).unwrap();
        }
        let model: ModelSpec = serde_json::from_value(json!({
            "id":"claude-sonnet-4-5","provider":"anthropic","context_window":100000,"max_output":1024
        })).unwrap();
        let provider = Arc::new(provider_for(&server, API_KEY));
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(session, provider, model, "test", store.clone())
                .with_max_steps_per_turn(3),
        );
        let result = runner.run_turn("Continue").await;
        let sent = server.recorded_requests();
        assert!(sent[0].body.contains("old result"));
        assert!(!sent[0].body.contains("private-proof"));
        if sent.len() != 1 {
            repeated.push(name);
            continue;
        }
        let Err(AgentError::Provider(ProviderError::Http {
            status: actual,
            message,
            retry_after,
        })) = result
        else {
            panic!("expected HTTP rejection for {name}");
        };
        assert_eq!(actual, status);
        assert_ne!(message, CODE);
        assert!(message.contains("encrypted content"));
        assert_eq!(
            retry_after,
            (status == 422).then_some(Duration::from_secs(30))
        );
        let rows = store.load_messages(session).unwrap();
        assert_eq!(&rows[..prior.len()], &prior);
        assert!(!rows[prior.len()..]
            .iter()
            .flat_map(|row| &row.parts)
            .any(|part| matches!(
                part,
                MessagePart::ToolCall { .. } | MessagePart::ToolResult { .. }
            )));
    }
    assert!(repeated.is_empty(), "unexpected retry at {repeated:?}");
}

#[tokio::test]
async fn cumulative_iteration_receipts_replace_earlier_totals_without_requesting_compaction() {
    let receipt = json!({
        "input_tokens":50,"output_tokens":200,"cache_read_input_tokens":90000,
        "iterations":[
            {"type":"message","input_tokens":100,"cache_read_input_tokens":90000,"output_tokens":20},
            {"type":"fallback_message","input_tokens":50,"cache_read_input_tokens":90000,"output_tokens":200}
        ]
    });
    let server = MockServer::start(vec![CassetteTurn{
        status:200,headers:HashMap::new(),sse_frames:vec![
            sse_frame("message_start",json!({"message":{"usage":{"input_tokens":100,"cache_read_input_tokens":90000,"cache_creation_input_tokens":500}}})),
            sse_frame("message_delta",json!({"usage":receipt})),
            sse_frame("message_delta",json!({"delta":{"stop_reason":"end_turn"},"usage":receipt})),
            sse_frame("message_stop",json!({"usage":{"iterations":[{"output_tokens":222}]}})),
        ]
    }]).await;
    let provider = provider_for(&server, API_KEY);
    let stream = provider
        .stream(request(
            "claude-opus-4-6",
            vec![user_message(1, "work")],
            1024,
        ))
        .await
        .unwrap();
    assert_eq!(
        collect_ok(stream).await,
        vec![
            StreamChunk::Usage(TokenUsage {
                input_tokens: 150,
                output_tokens: 222,
                cache_read_tokens: 180000,
                cache_write_tokens: 500
            }),
            StreamChunk::Done {
                stop_reason: "end_turn".into()
            },
        ]
    );
    assert_eq!(server.request_count(), 1);
    let sent = &server.recorded_requests()[0];
    assert_eq!(sent.header("anthropic-beta"), None);
    assert!(sent.json().get("context_management").is_none());
    assert!(sent.json().get("fallbacks").is_none());
}

#[tokio::test]
async fn stream_ending_before_message_stop_is_a_stream_error_not_done() {
    let server = MockServer::start(load_cassette("truncated_stream.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let items = collect(
        provider
            .stream(request(
                "claude-sonnet-4-5",
                vec![user_message(1, "hello")],
                256,
            ))
            .await
            .expect("stream opens"),
    )
    .await;
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0].as_ref().expect("first item is a text delta"),
        &StreamChunk::TextDelta("cut off".to_owned())
    );
    match items[1].as_ref().expect_err("second item must be an error") {
        ProviderError::Stream { message } => {
            assert!(message.contains("message_stop"), "message: {message}");
        }
        other => panic!("expected Stream error, got {other:?}"),
    }
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Ok(StreamChunk::Done { .. }))),
        "a truncated stream must never fake Done"
    );
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn corrupted_anthropic_frames_cannot_dispatch_or_replay_staged_tools() {
    use opencode_core::agent::{
        AgentError, AgentRunner, AgentRunnerConfig, InMemoryMessageStore, MessageStore,
    };
    use opencode_core::{ModelSpec, PermissionAction, Tool, ToolContext, ToolError, ToolOutput};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Record(AtomicUsize);

    #[async_trait::async_trait]
    impl Tool for Record {
        fn name(&self) -> &str {
            "record"
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new("record", "Count calls", json!({"type":"object"}))
        }
        fn permission_action(&self) -> Option<PermissionAction> {
            None
        }
        async fn execute(&self, _: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
            ctx.ensure_writable()?;
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput::text("recorded"))
        }
    }

    for (extra, valid) in [
        (
            "data: {\"type\":\"content_block_start\",\"data\":\"SECRET\"\n\n",
            false,
        ),
        (
            "event: content_block_start\ndata: {\"index\":1,\"note\":\"SECRET\"}\n\n",
            false,
        ),
        (
            "data: {\"type\":\"content_block_delta\",\"delta\":null,\"note\":\"SECRET\"}\n\n",
            false,
        ),
        (
            ": keep-alive\n\nevent: ping\ndata: pong\n\nevent: extension\ndata: SECRET\n\n",
            true,
        ),
    ] {
        let mut turns = vec![CassetteTurn {
            status: 200,
            headers: HashMap::new(),
            sse_frames: vec![
                sse_frame(
                    "message_start",
                    json!({"message":{"usage":{"input_tokens":9}}}),
                ),
                sse_frame(
                    "content_block_start",
                    json!({"index":0,"content_block":{
                        "type":"tool_use","name":"record","id":"c","input":{"n":1}
                    }}),
                ),
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n".into(),
                sse_frame(
                    "message_delta",
                    json!({"delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}),
                ),
                extra.to_owned(),
                "data: {\"type\":\"message_stop\"}\n\n".into(),
            ],
        }];
        turns.extend(load_cassette("text_stream.jsonl"));
        let server = MockServer::start(turns).await;
        let provider = Arc::new(provider_for(&server, API_KEY));
        let session = Uuid::new_v4();
        let store = Arc::new(InMemoryMessageStore::new());
        let record = Arc::new(Record::default());
        let model: ModelSpec = serde_json::from_value(json!({
            "id":"claude-sonnet-4-5","provider":"anthropic","context_window":100000,"max_output":1024
        })).unwrap();
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(session, provider, model, "test", store.clone())
                .with_tools(vec![record.clone()])
                .with_max_steps_per_turn(2),
        );
        let result = runner.run_turn("record once").await;
        assert_eq!(record.0.load(Ordering::SeqCst), usize::from(valid));
        if valid {
            assert!(result.is_ok());
        } else {
            assert!(matches!(
                &result,
                Err(AgentError::Provider(
                    ProviderError::Decode { .. } | ProviderError::Stream { .. }
                ))
            ));
            assert!(!result.err().unwrap().to_string().contains("SECRET"));
        }
        assert_eq!(server.request_count(), 1 + usize::from(valid));
        let messages = store.load_messages(session).unwrap();
        assert!(!format!("{messages:?}").contains("SECRET"));
        assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
            part,
            MessagePart::StepMeta {
                input_tokens: 9,
                output_tokens: 7,
                ..
            }
        )));
        assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
            part, MessagePart::ToolResult {call_id,is_error,..} if call_id=="c" && *is_error!=valid
        )));
    }
}

#[tokio::test]
async fn malformed_provider_json_maps_to_decode() {
    let server = MockServer::start(load_cassette("malformed_json.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let items = collect(
        provider
            .stream(request(
                "claude-sonnet-4-5",
                vec![user_message(1, "hello")],
                256,
            ))
            .await
            .expect("stream opens"),
    )
    .await;
    assert_eq!(items.len(), 1);
    match items[0].as_ref().expect_err("item must be an error") {
        ProviderError::Decode { message } => {
            assert!(
                message.contains("content_block_delta"),
                "message: {message}"
            );
        }
        other => panic!("expected Decode error, got {other:?}"),
    }
    assert_eq!(server.request_count(), 1);
}

#[tokio::test]
async fn transport_failures_map_to_transport() {
    // Port 1 on loopback is closed, so the connection is refused immediately.
    let provider = AnthropicProvider::new(AnthropicConfig {
        base_url: "http://127.0.0.1:1".to_owned(),
        api_key: API_KEY.to_owned(),
    })
    .with_retry_policy(fast_retry_policy());
    let error = open_error(
        &provider,
        request("claude-sonnet-4-5", vec![user_message(1, "hello")], 256),
    )
    .await;
    assert!(
        matches!(error, ProviderError::Transport { .. }),
        "expected Transport, got {error:?}"
    );
    assert_eq!(provider.retry_policy().max_retries, 3);
}

// =============================================================================
// 7. Forward compatibility
// =============================================================================

#[tokio::test]
async fn unknown_events_and_extra_json_keys_are_ignored() {
    let server = MockServer::start(load_cassette("forward_compat.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let chunks = collect_ok(
        provider
            .stream(request(
                "claude-sonnet-4-5",
                vec![user_message(1, "hello")],
                512,
            ))
            .await
            .expect("stream opens"),
    )
    .await;
    assert_eq!(
        chunks,
        vec![
            StreamChunk::TextDelta("Forward".to_owned()),
            StreamChunk::TextDelta(" compatible".to_owned()),
            StreamChunk::Usage(TokenUsage {
                input_tokens: 11,
                output_tokens: 9,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            }),
            StreamChunk::Done {
                stop_reason: "end_turn".to_owned(),
            },
        ]
    );
    assert_eq!(server.request_count(), 1);
}

// =============================================================================
// Cancellation on drop
// =============================================================================

#[tokio::test]
async fn dropping_the_stream_cancels_the_inflight_request() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind hanging listener");
    let address = listener.local_addr().expect("hanging listener address");
    let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let Ok((mut socket, _peer)) = listener.accept().await else {
            return;
        };
        let mut request_buffer = [0u8; 4096];
        let _ = socket.read(&mut request_buffer).await;
        let mut frames = String::new();
        frames.push_str(&sse_frame(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_hang",
                    "type": "message",
                    "role": "assistant",
                    "model": "claude-sonnet-4-5",
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {"input_tokens": 5, "output_tokens": 1}
                }
            }),
        ));
        frames.push_str(&sse_frame(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""}
            }),
        ));
        frames.push_str(&sse_frame(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "partial"}
            }),
        ));
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.write_all(frames.as_bytes()).await;
        let _ = socket.flush().await;
        // Keep the response open until the client drops the stream; the read only completes
        // once the client's connection is closed (i.e. the request was actually cancelled).
        let mut probe = [0u8; 1];
        let _ = socket.read(&mut probe).await;
        let _ = closed_tx.send(());
    });

    let provider = AnthropicProvider::new(AnthropicConfig {
        base_url: format!("http://{address}"),
        api_key: API_KEY.to_owned(),
    })
    .with_retry_policy(fast_retry_policy());
    let mut stream = provider
        .stream(request(
            "claude-sonnet-4-5",
            vec![user_message(1, "hello")],
            256,
        ))
        .await
        .expect("stream opens");
    let first = stream
        .next()
        .await
        .expect("first chunk arrives")
        .expect("first chunk is ok");
    assert_eq!(first, StreamChunk::TextDelta("partial".to_owned()));
    drop(stream);

    tokio::time::timeout(Duration::from_secs(2), closed_rx)
        .await
        .expect("server should observe the cancelled connection")
        .expect("server closed signal");
}

#[tokio::test]
async fn anthropic_refuses_redirects_without_forwarding_custom_auth_or_conversations() {
    let target = MockServer::start(Vec::new()).await;
    for status in [307, 308] {
        let origin = MockServer::start(vec![CassetteTurn {
            status,
            headers: HashMap::from([(
                "Location".to_owned(),
                format!("{}/private?secret=location-key", target.base_url),
            )]),
            sse_frames: vec!["private response body".to_owned()],
        }])
        .await;
        let error = open_error(
            &provider_for(&origin, API_KEY),
            request("claude", vec![user_message(1, "private transcript")], 256),
        )
        .await;
        assert!(matches!(error,ProviderError::Http{status:s,..} if s==status));
        assert!(!error.is_retryable());
        assert!(!error.to_string().contains("location-key"));
        assert!(!error.to_string().contains("private"));
        assert_eq!(origin.request_count(), 1);
        assert_eq!(
            origin.recorded_requests()[0].header("x-api-key"),
            Some(API_KEY)
        );
        assert_eq!(target.request_count(), 0);
    }
}

fn private_attachment_requests() -> Vec<CompletionRequest> {
    let tool_image = opencode_core::ToolResultImage::new(
        "image/png",
        "iVBORw0KGgo=",
        Some("PRIVATE.png".into()),
    );
    [
        (
            Role::User,
            MessagePart::document(
                "application/pdf",
                "JVBERi0xLjQK",
                Some("PRIVATE.pdf".into()),
            ),
        ),
        (
            Role::User,
            MessagePart::image("image/png", "iVBORw0KGgo=", Some("PRIVATE.png".into())),
        ),
        (
            Role::Tool,
            MessagePart::tool_result_with_images(
                "call",
                "screenshot",
                "",
                false,
                false,
                vec![tool_image],
            ),
        ),
    ]
    .into_iter()
    .map(|(role, part)| request("claude", vec![message(1, role, vec![part])], 256))
    .collect()
}

#[tokio::test]
async fn anthropic_private_attachments_hide_http_and_malformed_body_without_enabling_thinking() {
    for (status, detail, visible) in [
        (400, "too many images PRIVATE", "Too many images"),
        (
            400,
            "at most 3 images per message PRIVATE",
            "Too many images (at most 3 images per message)",
        ),
        (
            422,
            r#"{"error":{"message":"Maximum number of PDFs is 2 PRIVATE"},"input":"at most 8 images"}"#,
            "Too many documents (at most 2 documents per request)",
        ),
        (422, "prompt too long PRIVATE", "context_length_exceeded"),
        (401, "PRIVATE", "HTTP 401"),
        (413, "PRIVATE", "Request body too large"),
        (
            400,
            "max_tokens must be less than PRIVATE",
            "output token budget",
        ),
        (400, "PRIVATE", "Anthropic rejected"),
        (
            400,
            r#"{"input":"prompt too long PRIVATE"#,
            "Anthropic rejected",
        ),
    ] {
        let requests = private_attachment_requests();
        let turn = CassetteTurn {
            status,
            headers: HashMap::from([("X-Provider-Details".into(), "PRIVATE".into())]),
            sse_frames: vec![detail.into()],
        };
        let server = MockServer::start(vec![turn; requests.len()]).await;
        for req in requests {
            let err = open_error(&provider_for(&server, API_KEY), req).await;
            assert!(!format!("{err:?} {err}").contains("PRIVATE"));
            assert!(err.to_string().contains(visible), "{err}");
        }
        assert_eq!(server.request_count(), 3);
        for sent in server.recorded_requests() {
            assert_eq!(sent.header("anthropic-beta"), None);
            assert!(sent.json()["thinking"].is_null());
        }
    }
}

#[tokio::test]
async fn anthropic_attachment_stream_errors_omit_body_and_serde_values() {
    for frame in [
        "event: error\ndata: {\"error\":{\"message\":\"PRIVATE\"}}\n\n",
        "event: content_block_start\ndata: {\"index\":\"PRIVATE\"}\n\n",
        "event: error\ndata: {\"error\":\"PRIVATE\"\n\n",
    ] {
        let requests = private_attachment_requests();
        let turn = CassetteTurn {
            status: 200,
            headers: HashMap::new(),
            sse_frames: vec![frame.into()],
        };
        let server = MockServer::start(vec![turn; requests.len()]).await;
        for req in requests {
            let client = provider_for(&server, API_KEY);
            let stream = client.stream(req).await.expect("stream should open");
            let items = collect(stream).await;
            assert!(matches!(items.as_slice(), [Err(_)]), "{items:?}");
            assert!(!format!("{items:?}").contains("PRIVATE"));
        }
        assert_eq!(server.request_count(), 3);
    }
}

#[tokio::test]
async fn structured_messages_preserve_effort_and_omit_unspecified_fields() {
    let mut turns = load_cassette("retry_429_then_ok.jsonl");
    turns.extend(load_cassette("text_stream.jsonl"));
    let server = MockServer::start(turns).await;
    let client = provider_for(&server, API_KEY);
    let schema = json!({"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false});
    for effort in [Some(ReasoningEffort::High), None] {
        let mut req = request("claude-sonnet-4-6", vec![user_message(1, "answer")], 2048);
        req.reasoning_effort = effort;
        let stream = client
            .stream_structured(req, false, std::sync::Arc::new(|_, _, _| {}), &schema)
            .await
            .unwrap();
        assert!(!collect_ok(stream).await.is_empty());
    }
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 3);
    let format = json!({"type":"json_schema","schema":schema});
    for (i, request) in requests.iter().enumerate() {
        let body = request.json();
        assert_eq!(body["output_config"]["format"], format);
        if i < 2 {
            assert_eq!(body["output_config"]["effort"], "high");
            assert_eq!(body["thinking"]["type"], "adaptive");
        } else {
            assert_eq!(body["output_config"], json!({"format":format}));
        }
    }
}

#[tokio::test]
async fn message_stop_finishes_without_waiting_for_http_eof_or_consuming_late_errors() {
    for hold_open in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            assert!(read_recorded_request(&mut socket).await.unwrap().is_some());
            let mut body = load_cassette("text_stream.jsonl")[0].sse_frames.concat();
            if hold_open {
                body.push_str(&sse_frame("error",json!({"type":"error","error":{"type":"overloaded_error","message":"late error"}})));
            }
            // In both cases the advertised HTTP body extends beyond the
            // completed message. Simulate a stalled stream and a truncated one.
            let response=format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()+1024);
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
            if hold_open {
                let _ = held.await;
            }
        });
        let provider = AnthropicProvider::new(AnthropicConfig {
            base_url: format!("http://{address}"),
            api_key: API_KEY.into(),
        })
        .with_retry_policy(fast_retry_policy());
        let req = request(
            "claude-sonnet-4-5",
            vec![user_message(1, "Say hello.")],
            1024,
        );
        let chunks = tokio::time::timeout(Duration::from_secs(10), async {
            collect_ok(provider.stream(req).await.unwrap()).await
        })
        .await
        .expect("reply must terminate at the provider boundary");
        let _ = release.send(());
        task.await.unwrap();
        assert_eq!(
            chunks,
            vec![
                StreamChunk::TextDelta("Hello".into()),
                StreamChunk::TextDelta(", ".into()),
                StreamChunk::TextDelta("world!".into()),
                StreamChunk::Usage(TokenUsage {
                    input_tokens: 25,
                    output_tokens: 15,
                    cache_read_tokens: 5,
                    cache_write_tokens: 10
                }),
                StreamChunk::Done {
                    stop_reason: "end_turn".into()
                }
            ]
        );
    }
}

#[tokio::test]
async fn switching_models_shortens_foreign_tool_ids_but_keeps_own_and_unknown_steps_intact() {
    let server = MockServer::start(load_cassette("same_role_merge.jsonl")).await;
    let provider = provider_for(&server, API_KEY);
    let model = "claude-sonnet-4-5";
    let long = format!("foreign_{}", "q".repeat(49));
    let alias = "call_9095b60b28ca460e22b0bd42cc8c936b";
    let mut messages = vec![user_message(1, "first")];
    for (i, source) in ["remote/model", model, ""].into_iter().enumerate() {
        let mut parts = vec![MessagePart::tool_call(
            long.clone(),
            "read",
            json!({"path":long}),
        )];
        if !source.is_empty() {
            parts.push(MessagePart::step_meta(source, 1, 2, 0, 0, 0.0));
        }
        messages.push(message(2 + i as u128 * 2, Role::Assistant, parts));
        messages.push(message(
            3 + i as u128 * 2,
            Role::Tool,
            vec![MessagePart::tool_result(
                long.clone(),
                "read",
                long.clone(),
                false,
                false,
            )],
        ));
    }
    let result = collect_ok(
        provider
            .stream(request(model, messages, 1024))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(result[0], StreamChunk::TextDelta("merged-ok".into()));
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json();
    for (i, wire) in [alias, long.as_str(), long.as_str()]
        .into_iter()
        .enumerate()
    {
        let call = &body["messages"][1 + i * 2]["content"][0];
        let result = &body["messages"][2 + i * 2]["content"][0];
        assert_eq!(call["id"], wire);
        assert_eq!(result["tool_use_id"], wire);
        assert_eq!(call["input"]["path"], long);
        assert_eq!(result["content"], long);
    }
}

#[tokio::test]
async fn provider_api_messages_keeps_the_base_prefix_and_uses_the_configured_path() {
    use opencode_core::model::ProviderApi;
    let server = MockServer::start(load_cassette("text_stream.jsonl")).await;
    let provider = AnthropicProvider::new(AnthropicConfig::new(
        format!("{}/api/team/", server.base_url),
        API_KEY,
    ))
    .with_api_override(Some(&ProviderApi::Messages("/stream/v2".into())));
    let req = request(
        "claude-sonnet-4-5",
        vec![user_message(1, "Say hello.")],
        1024,
    );
    let chunks = collect_ok(provider.stream(req).await.unwrap()).await;
    assert!(matches!(chunks.last(), Some(StreamChunk::Done { .. })));
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/api/team/stream/v2");
    assert_eq!(requests[0].headers["x-api-key"], API_KEY);
}
