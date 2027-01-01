//! Cassette replay tests for `OpenAiCompatProvider`.
//!
//! Every request is served by a local `tokio::net::TcpListener` mock that
//! replays `tests/cassettes/openai_compat/*.jsonl` turns over loopback. No real
//! network or API keys are used and all retry delays are reduced to
//! milliseconds.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use uuid::Uuid;

use opencode_core::message::{Message, MessagePart, Role, TokenUsage, ToolResultImage};
use opencode_core::provider::{
    CompletionRequest, PromptCacheBreakpoint, Provider, ProviderError, ReasoningEffort, StreamChunk,
};
use opencode_core::tool::ToolDefinition;
use opencode_providers::openai_compat::{OpenAiCompatConfig, OpenAiCompatProvider, RetryPolicy};

// =============================================================================
// Cassette loading
// =============================================================================

#[derive(Debug, Clone)]
struct CassetteTurn {
    status: u16,
    headers: HashMap<String, String>,
    sse_frames: Vec<String>,
}

fn load_cassette(name: &str) -> Vec<CassetteTurn> {
    let directory =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/cassettes/openai_compat");
    let path = directory.join(name);
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read cassette {}: {error}", path.display()));
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| parse_cassette_turn(line, name))
        .collect()
}

fn parse_cassette_turn(line: &str, name: &str) -> CassetteTurn {
    let value: Value = serde_json::from_str(line)
        .unwrap_or_else(|error| panic!("invalid cassette JSON in {name}: {error}"));
    let status = value
        .get("status")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("cassette turn in {name} is missing a numeric status"));
    let status = u16::try_from(status)
        .unwrap_or_else(|error| panic!("invalid cassette status in {name}: {error}"));
    let headers = value
        .get("headers")
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .filter_map(|(key, value)| {
                    value.as_str().map(|value| (key.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    let sse_frames = value
        .get("sse_frames")
        .and_then(Value::as_array)
        .map(|frames| {
            frames
                .iter()
                .filter_map(|frame| frame.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    CassetteTurn {
        status,
        headers,
        sse_frames,
    }
}

// =============================================================================
// Local mock HTTP server
// =============================================================================

#[derive(Debug, Clone, PartialEq)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Value,
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockServer {
    async fn start(turns: Vec<CassetteTurn>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock cassette listener");
        let address = listener.local_addr().expect("mock listener address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            let mut remaining: VecDeque<CassetteTurn> = turns.into_iter().collect();
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let Some(request) = read_request(&mut socket).await else {
                    continue;
                };
                recorded
                    .lock()
                    .expect("recorded requests lock")
                    .push(request);
                match remaining.pop_front() {
                    Some(turn) => serve_turn(&mut socket, &turn).await,
                    None => {
                        write_simple_response(
                            &mut socket,
                            500,
                            "mock cassette exhausted: unexpected extra HTTP request",
                        )
                        .await;
                    }
                }
            }
        });
        Self {
            base_url: format!("http://{address}"),
            requests,
            task,
        }
    }

    async fn from_cassette(name: &str) -> Self {
        Self::start(load_cassette(name)).await
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .expect("recorded requests lock")
            .clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn read_request(socket: &mut TcpStream) -> Option<RecordedRequest> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > 128 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

async fn serve_turn(socket: &mut TcpStream, turn: &CassetteTurn) {
    let reason = match turn.status {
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
    };
    let mut head = format!("HTTP/1.1 {} {}\r\n", turn.status, reason);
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
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    if socket.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    for frame in &turn.sse_frames {
        if socket.write_all(frame.as_bytes()).await.is_err() {
            return;
        }
    }
    let _ = socket.flush().await;
    let _ = socket.shutdown().await;
}

async fn write_simple_response(socket: &mut TcpStream, status: u16, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} Error\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
}

// =============================================================================
// Provider and request helpers
// =============================================================================

fn fast_retry_policy() -> RetryPolicy {
    RetryPolicy {
        max_retries: 3,
        base_delay: Duration::from_millis(1),
        max_delay: Duration::from_millis(5),
    }
}

fn provider_with_policy(base_url: &str, policy: RetryPolicy) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: base_url.to_string(),
        api_key: "test-key".to_string(),
    })
    .with_retry_policy(policy)
}

fn provider(base_url: &str) -> OpenAiCompatProvider {
    provider_with_policy(base_url, fast_retry_policy())
}

fn base_request() -> CompletionRequest {
    CompletionRequest {
        model_id: "gpt-4o-mini".to_string(),
        system_prompt: "You are a concise test assistant.".to_string(),
        messages: vec![Message::text(Uuid::nil(), Role::User, "Say hello.", 1_000)],
        tools: Vec::new(),
        max_tokens: 128,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: Vec::new(),
    }
}

async fn collect_chunks(
    provider: &OpenAiCompatProvider,
    request: CompletionRequest,
) -> Vec<Result<StreamChunk, ProviderError>> {
    let stream = provider.stream(request).await.expect("stream should start");
    stream.collect::<Vec<_>>().await
}

fn ok_chunks(items: &[Result<StreamChunk, ProviderError>]) -> Vec<&StreamChunk> {
    items
        .iter()
        .map(|item| {
            item.as_ref()
                .unwrap_or_else(|error| panic!("unexpected stream error: {error:?}"))
        })
        .collect()
}

// =============================================================================
// 1. Basic text + usage
// =============================================================================

#[tokio::test]
async fn basic_text_stream_asserts_request_and_maps_usage() {
    let server = MockServer::from_cassette("basic_text.jsonl").await;
    // Trailing slash on base_url is trimmed; base_url already includes /v1.
    let provider = provider(&format!("{}/v1/", server.base_url));
    let mut request = base_request();
    request.tools = vec![ToolDefinition::new(
        "read",
        "Read a file from disk",
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        }),
    )];

    let items = collect_chunks(&provider, request).await;
    let chunks = ok_chunks(&items);
    assert_eq!(chunks.len(), 5, "unexpected chunks: {chunks:?}");
    assert_eq!(chunks[0], &StreamChunk::TextDelta("Hello".to_string()));
    assert_eq!(chunks[1], &StreamChunk::TextDelta(", ".to_string()));
    assert_eq!(chunks[2], &StreamChunk::TextDelta("world!".to_string()));
    assert_eq!(
        chunks[3],
        &StreamChunk::Usage(TokenUsage {
            input_tokens: 12,
            output_tokens: 5,
            cache_read_tokens: 4,
            cache_write_tokens: 2,
        })
    );
    assert_eq!(
        chunks[4],
        &StreamChunk::Done {
            stop_reason: "stop".to_string(),
        }
    );
    assert_eq!(
        chunks
            .iter()
            .filter(|chunk| matches!(chunk, StreamChunk::Done { .. }))
            .count(),
        1,
        "Done must be emitted exactly once"
    );
    assert!(
        matches!(chunks.last(), Some(StreamChunk::Done { .. })),
        "Done must be the final chunk"
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let recorded = &requests[0];
    assert_eq!(recorded.method, "POST");
    assert_eq!(recorded.path, "/v1/chat/completions");
    assert_eq!(
        recorded.headers.get("authorization").map(String::as_str),
        Some("Bearer test-key")
    );
    assert_eq!(
        recorded.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        recorded.headers.get("accept").map(String::as_str),
        Some("text/event-stream")
    );

    let body = &recorded.body;
    assert_eq!(body["model"], "gpt-4o-mini");
    assert_eq!(body["max_tokens"], 128);
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"], json!({ "include_usage": true }));
    assert!(
        body.get("temperature").is_none(),
        "temperature must be omitted when None"
    );
    assert!(
        body.get("reasoning_effort").is_none(),
        "reasoning_effort must be omitted when None"
    );
    assert_eq!(
        body["messages"],
        json!([
            { "role": "system", "content": "You are a concise test assistant." },
            { "role": "user", "content": "Say hello." }
        ])
    );
    assert_eq!(
        body["tools"],
        json!([{
            "type": "function",
            "function": {
                "name": "read",
                "description": "Read a file from disk",
                "parameters": {
                    "type": "object",
                    "properties": { "path": { "type": "string" } },
                    "required": ["path"]
                }
            }
        }])
    );
}

#[tokio::test]
async fn request_includes_temperature_and_reasoning_effort_only_when_set() {
    let server = MockServer::from_cassette("basic_text.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let mut request = base_request();
    request.temperature = Some(0.25);
    request.reasoning_effort = Some(ReasoningEffort::High);

    let items = collect_chunks(&provider, request).await;
    assert!(matches!(items.last(), Some(Ok(StreamChunk::Done { .. }))));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let body = &requests[0].body;
    assert_eq!(body["temperature"], json!(0.25));
    assert_eq!(body["reasoning_effort"], "high");
}

// =============================================================================
// 2. Fragmented tool calls
// =============================================================================

#[tokio::test]
async fn fragmented_tool_calls_are_assembled_per_index() {
    let server = MockServer::from_cassette("fragmented_tool_calls.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);

    let starts: Vec<(String, String)> = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::ToolCallStart { call_id, name } => Some((call_id.clone(), name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 2, "expected exactly one start per tool call");
    assert_eq!(
        starts,
        vec![
            ("call_beta".to_string(), "grep".to_string()),
            ("call_alpha".to_string(), "read".to_string()),
        ],
        "id and name fragments must map per streaming index"
    );

    let mut names: HashMap<String, String> = HashMap::new();
    let mut arguments: HashMap<String, String> = HashMap::new();
    let mut deltas: HashMap<String, Vec<String>> = HashMap::new();
    let mut started: HashSet<String> = HashSet::new();
    for chunk in &chunks {
        match chunk {
            StreamChunk::ToolCallStart { call_id, name } => {
                assert!(
                    names.insert(call_id.clone(), name.clone()).is_none(),
                    "duplicate ToolCallStart for {call_id}"
                );
                started.insert(call_id.clone());
            }
            StreamChunk::ToolCallArgsDelta { call_id, delta } => {
                assert!(
                    started.contains(call_id),
                    "argument delta emitted before ToolCallStart for {call_id}"
                );
                deltas
                    .entry(call_id.clone())
                    .or_default()
                    .push(delta.clone());
                arguments
                    .entry(call_id.clone())
                    .or_default()
                    .push_str(delta);
            }
            _ => {}
        }
    }
    assert_eq!(names.get("call_alpha").map(String::as_str), Some("read"));
    assert_eq!(names.get("call_beta").map(String::as_str), Some("grep"));
    assert_eq!(
        deltas.get("call_alpha"),
        Some(&vec![
            "{\"path\":\"RE".to_string(),
            "ADME.md\"}".to_string()
        ]),
        "an argument fragment received before the name must be buffered until ToolCallStart"
    );
    assert_eq!(
        deltas.get("call_beta"),
        Some(&vec![
            "{\"pattern\":\"fn ".to_string(),
            "main\"}".to_string()
        ])
    );

    let alpha_text = arguments.get("call_alpha").expect("alpha arguments");
    let beta_text = arguments.get("call_beta").expect("beta arguments");
    assert_eq!(
        serde_json::from_str::<Value>(alpha_text).expect("alpha arguments are valid JSON"),
        json!({ "path": "README.md" })
    );
    assert_eq!(
        serde_json::from_str::<Value>(beta_text).expect("beta arguments are valid JSON"),
        json!({ "pattern": "fn main" })
    );

    let usage_index = chunks
        .iter()
        .position(|chunk| matches!(chunk, StreamChunk::Usage(_)))
        .expect("usage chunk");
    let done_index = chunks
        .iter()
        .position(|chunk| matches!(chunk, StreamChunk::Done { .. }))
        .expect("done chunk");
    assert_eq!(done_index, chunks.len() - 1, "Done must be last");
    assert!(usage_index < done_index, "Usage must precede Done");
    assert_eq!(
        chunks[usage_index],
        &StreamChunk::Usage(TokenUsage {
            input_tokens: 20,
            output_tokens: 9,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        })
    );
    assert_eq!(
        chunks[done_index],
        &StreamChunk::Done {
            stop_reason: "tool_calls".to_string(),
        }
    );
}

#[tokio::test]
async fn sse_frames_split_across_network_chunks_are_buffered() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind split-frame listener");
    let address = listener.local_addr().expect("split-frame listener address");
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener
            .accept()
            .await
            .expect("accept split-frame connection");
        let _ = read_request(&mut socket).await;
        let _ = socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await;
        // Split one SSE frame in the middle of a JSON string; flush each half.
        let _ = socket
            .write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"con")
            .await;
        let _ = socket.flush().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = socket
            .write_all(b"tent\":\"split across chunks\"},\"finish_reason\":null}]}\n\n")
            .await;
        let _ = socket
            .write_all(
                b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            )
            .await;
        let _ = socket.write_all(b"data: [DONE]\n\n").await;
        let _ = socket.flush().await;
        let _ = socket.shutdown().await;
    });

    let provider = provider(&format!("http://{address}/v1"));
    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);
    assert_eq!(
        chunks,
        vec![
            &StreamChunk::TextDelta("split across chunks".to_string()),
            &StreamChunk::Done {
                stop_reason: "stop".to_string(),
            },
        ],
        "a partial SSE frame must be buffered across network chunks"
    );
    server.await.expect("split-frame server task");
}

#[tokio::test]
async fn empty_event_fields_clear_a_prior_name_across_fragmented_and_adjacent_events() {
    let turns = vec![CassetteTurn {
        status: 200,
        headers: HashMap::from([("content-type".to_string(),"text/event-stream".to_string())]),
        sse_frames: vec![
            "\u{feff}event: error\r".into(),
            "\nevent:\r\ndata: {\r\n: keep alive\r\ndata: \"choices\": [\r".into(),
            "\ndata: {\"index\":0,\"delta\":{\"content\":\"A🙂 {]\"}}\r\ndata: ]}\r\n".into(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"B\"}}]}\r\n\r\n".into(),
            "event: error\nevent\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n".into(),
            "data: [DONE]\n\n".into(),
        ],
    }];
    let server = MockServer::start(turns).await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    assert_eq!(
        ok_chunks(&items),
        vec![
            &StreamChunk::TextDelta("A🙂 {]".into()),
            &StreamChunk::TextDelta("B".into()),
            &StreamChunk::Done {
                stop_reason: "stop".into()
            }
        ]
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn back_to_back_data_lines_without_blank_separator_are_processed() {
    let turns = vec![CassetteTurn {
        status: 200,
        headers: HashMap::from([(
            "content-type".to_string(),
            "text/event-stream".to_string(),
        )]),
        sse_frames: vec![
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"tight\"},\"finish_reason\":null}]}\n"
                .to_string(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n".to_string(),
            "data: [DONE]\n".to_string(),
        ],
    }];
    let server = MockServer::start(turns).await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);
    assert_eq!(
        chunks,
        vec![
            &StreamChunk::TextDelta("tight".to_string()),
            &StreamChunk::Done {
                stop_reason: "stop".to_string(),
            },
        ]
    );
    assert_eq!(server.requests().len(), 1);
}

// =============================================================================
// 3. Reasoning content + replay
// =============================================================================

#[tokio::test]
async fn reasoning_content_streams_and_replays() {
    let server = MockServer::from_cassette("reasoning_content.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);

    let reasoning: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::ReasoningDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasoning, "Let me think. The answer is 42.");
    assert_eq!(
        chunks
            .iter()
            .filter(|chunk| matches!(chunk, StreamChunk::ReasoningDelta(_)))
            .count(),
        2,
        "each reasoning_content delta must map to ReasoningDelta"
    );
    let text: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Therefore, 42.");
    assert!(matches!(
        chunks.last(),
        Some(StreamChunk::Done { stop_reason }) if stop_reason == "stop"
    ));

    // Second request built from the persisted Reasoning part replays it as
    // `reasoning_content` on the assistant wire message.
    let mut follow_up = base_request();
    follow_up.messages = vec![
        Message::text(Uuid::nil(), Role::User, "What is the answer?", 1_000),
        Message::new(
            Uuid::nil(),
            Role::Assistant,
            vec![
                MessagePart::reasoning(reasoning.clone(), None),
                MessagePart::text("Therefore, 42."),
            ],
            1_001,
        ),
        Message::text(Uuid::nil(), Role::User, "Confirm it.", 1_002),
    ];
    let second = collect_chunks(&provider, follow_up).await;
    assert!(matches!(second.last(), Some(Ok(StreamChunk::Done { .. }))));

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let messages = requests[1].body["messages"]
        .as_array()
        .expect("messages array");
    assert_eq!(messages.len(), 4);
    let assistant = &messages[2];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(
        assistant["reasoning_content"],
        "Let me think. The answer is 42."
    );
    assert_eq!(assistant["content"], "Therefore, 42.");
    assert!(
        messages[1].get("reasoning_content").is_none(),
        "reasoning_content belongs on assistant messages only"
    );
}

// =============================================================================
// 4. Message conversion
// =============================================================================

#[tokio::test]
async fn message_conversion_preserves_order_and_omits_step_meta() {
    let server = MockServer::from_cassette("message_conversion.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let session = Uuid::nil();
    let mut request = base_request();
    request.system_prompt = "System prompt for conversion test.".to_string();
    request.tools = vec![ToolDefinition::new(
        "read",
        "Read a file from disk",
        json!({ "type": "object" }),
    )];
    request.messages = vec![
        Message::new(
            session,
            Role::User,
            vec![
                MessagePart::text("First question"),
                MessagePart::text("Second line"),
            ],
            1_000,
        ),
        Message::new(
            session,
            Role::Assistant,
            vec![
                MessagePart::reasoning("Internal thought", None),
                MessagePart::text("I will read the file."),
                MessagePart::tool_call("call_1", "read", json!({ "path": "src/main.rs" })),
                MessagePart::tool_call("call_2", "grep", json!({ "pattern": "TODO" })),
                MessagePart::step_meta("gpt-4o-mini", 10, 3, 0, 0, 0.001),
            ],
            1_001,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result(
                "call_1",
                "read",
                "fn main() {}",
                false,
                false,
            )],
            1_002,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result(
                "call_2",
                "grep",
                "no matches",
                false,
                false,
            )],
            1_003,
        ),
        Message::new(
            session,
            Role::User,
            vec![
                MessagePart::compaction("Earlier conversation was compacted.", Uuid::nil()),
                MessagePart::text("Continue from here."),
            ],
            1_004,
        ),
        Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::step_meta("gpt-4o-mini", 1, 1, 0, 0, 0.0)],
            1_005,
        ),
        Message::text(session, Role::User, "Final question.", 1_006),
    ];
    request.prompt_cache_breakpoints = vec![
        PromptCacheBreakpoint::SystemPrompt,
        PromptCacheBreakpoint::Tool { index: 0 },
        PromptCacheBreakpoint::Message {
            message_id: Uuid::nil(),
            part_index: 0,
        },
    ];

    let items = collect_chunks(&provider, request).await;
    assert!(matches!(items.last(), Some(Ok(StreamChunk::Done { .. }))));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let body = &requests[0].body;
    let messages = body["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 7, "unexpected wire messages: {messages:#?}");
    assert_eq!(
        messages[0],
        json!({ "role": "system", "content": "System prompt for conversion test." }),
        "system_prompt must be the first message"
    );
    assert_eq!(
        messages[1],
        json!({ "role": "user", "content": "First question\nSecond line" }),
        "multiple Text parts merge with newlines"
    );

    let assistant = &messages[2];
    assert_eq!(assistant["role"], "assistant");
    assert_eq!(assistant["content"], "I will read the file.");
    assert_eq!(assistant["reasoning_content"], "Internal thought");
    assert!(assistant.get("tool_call_id").is_none());
    let tool_calls = assistant["tool_calls"]
        .as_array()
        .expect("assistant tool_calls");
    assert_eq!(tool_calls.len(), 2);
    assert_eq!(tool_calls[0]["id"], "call_1");
    assert_eq!(tool_calls[0]["type"], "function");
    assert_eq!(tool_calls[0]["function"]["name"], "read");
    assert_eq!(
        serde_json::from_str::<Value>(
            tool_calls[0]["function"]["arguments"]
                .as_str()
                .expect("tool call arguments are a JSON string")
        )
        .expect("tool call arguments parse as JSON"),
        json!({ "path": "src/main.rs" })
    );
    assert_eq!(tool_calls[1]["id"], "call_2");
    assert_eq!(tool_calls[1]["function"]["name"], "grep");
    assert_eq!(
        serde_json::from_str::<Value>(
            tool_calls[1]["function"]["arguments"]
                .as_str()
                .expect("tool call arguments are a JSON string")
        )
        .expect("tool call arguments parse as JSON"),
        json!({ "pattern": "TODO" })
    );

    assert_eq!(
        messages[3],
        json!({ "role": "tool", "tool_call_id": "call_1", "content": "fn main() {}" })
    );
    assert_eq!(
        messages[4],
        json!({ "role": "tool", "tool_call_id": "call_2", "content": "no matches" })
    );
    assert_eq!(
        messages[5],
        json!({
            "role": "user",
            "content": "Earlier conversation was compacted.\nContinue from here."
        }),
        "compaction summary must be rendered as plain text in order"
    );
    assert_eq!(
        messages[6],
        json!({ "role": "user", "content": "Final question." }),
        "StepMeta-only messages are omitted"
    );

    let encoded = body.to_string();
    assert!(
        !encoded.contains("cache_control"),
        "breakpoints are Anthropic-specific"
    );
    assert!(!encoded.contains("prompt_cache_breakpoints"));
    assert!(!encoded.contains("step_meta"));
    assert!(!encoded.contains("cost_usd"));
}

// =============================================================================
// 5. Retries and errors
// =============================================================================

#[tokio::test]
async fn observed_chat_and_responses_retry_only_up_to_the_budget_with_effective_delays() {
    for suffix in ["/v1", "/v1/responses"] {
        let server = MockServer::start(vec![
            parse_cassette_turn(
                r#"{"status":429,"headers":{"retry-after-ms":"3.3","retry-after":"50"}}"#,
                "milliseconds",
            ),
            parse_cassette_turn(
                r#"{"status":529,"headers":{"retry-after":"0"}}"#,
                "immediate",
            ),
            parse_cassette_turn(
                r#"{"status":502,"headers":{"retry-after":"0.006"}}"#,
                "fraction",
            ),
            parse_cassette_turn(
                r#"{"status":503,"headers":{"retry-after":"0"}}"#,
                "exhausted",
            ),
        ])
        .await;
        let client = provider(&format!("{}{suffix}", server.base_url));
        let (tx, rx) = std::sync::mpsc::channel();
        let result = client
            .stream_observed(
                base_request(),
                false,
                Arc::new(move |attempt, delay, status| tx.send((attempt, delay, status)).unwrap()),
            )
            .await;
        let Err(error) = result else {
            panic!("The final 503 must exhaust the retry budget");
        };
        assert_eq!(error.status(), Some(503));
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            vec![
                (1, Duration::from_millis(4), Some(429)),
                (2, Duration::ZERO, Some(529)),
                (3, Duration::from_millis(6), Some(502)),
            ]
        );
        let sent = server.requests();
        assert_eq!(sent.len(), 4);
        assert!(sent.iter().all(|req| req.body == sent[0].body));
    }
}

#[tokio::test]
async fn observed_document_processing_failure_skips_the_retry_observer() {
    let server = MockServer::start(vec![CassetteTurn {
        status: 503,
        headers: HashMap::from([("x-should-retry".into(), "true".into())]),
        sse_frames: vec!["PRIVATE".into()],
    }])
    .await;
    let client = provider(&server.base_url).with_provider_id("openrouter");
    let Err(error) = client
        .stream_observed(
            media_request(false),
            false,
            Arc::new(|_, _, _| panic!("Document parsing may already have been billed")),
        )
        .await
    else {
        panic!("The document error must surface before streaming");
    };
    assert_eq!(error.status(), Some(503));
    assert!(error.to_string().contains("billed"));
    assert!(!error.to_string().contains("PRIVATE"));
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn retries_429_then_succeeds_with_two_attempts() {
    let server = MockServer::from_cassette("retry_429_then_200.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));

    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);
    let text: String = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::TextDelta(delta) => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Recovered after retry.");
    assert!(chunks.iter().any(|chunk| matches!(
        chunk,
        StreamChunk::Usage(TokenUsage {
            input_tokens: 3,
            output_tokens: 4,
            ..
        })
    )));
    assert!(matches!(
        chunks.last(),
        Some(StreamChunk::Done { stop_reason }) if stop_reason == "stop"
    ));

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "429 must be retried exactly once");
    assert_eq!(
        requests[0].body, requests[1].body,
        "retries must replay the same request body"
    );
}

#[tokio::test]
async fn non_retryable_400_is_returned_without_retry() {
    let server = MockServer::from_cassette("status_400.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let error = match provider.stream(base_request()).await {
        Ok(_) => panic!("a 400 response must not succeed"),
        Err(error) => error,
    };
    match &error {
        ProviderError::Http {
            status,
            message,
            retry_after,
        } => {
            assert_eq!(*status, 400);
            assert!(
                message.contains("bad request body"),
                "expected response body excerpt, got: {message}"
            );
            assert_eq!(*retry_after, None);
        }
        other => panic!("expected ProviderError::Http 400, got {other:?}"),
    }
    assert_eq!(error.status(), Some(400));
    assert!(!error.is_retryable());
    assert_eq!(server.requests().len(), 1, "400 must not be retried");
    assert!(
        !error.to_string().contains("test-key"),
        "API key must not leak into error messages"
    );
}

#[tokio::test]
async fn authentication_failures_map_to_auth_without_retry() {
    let server = MockServer::from_cassette("status_401.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let error = match provider.stream(base_request()).await {
        Ok(_) => panic!("a 401 response must not succeed"),
        Err(error) => error,
    };
    match &error {
        ProviderError::Auth { message } => assert!(
            message.contains("invalid api key"),
            "expected response body excerpt, got: {message}"
        ),
        other => panic!("expected ProviderError::Auth, got {other:?}"),
    }
    assert_eq!(server.requests().len(), 1, "401 must not be retried");
}

#[tokio::test]
async fn forbidden_maps_to_auth_without_retry() {
    let turns = vec![CassetteTurn {
        status: 403,
        headers: HashMap::from([("content-type".to_string(), "application/json".to_string())]),
        sse_frames: vec!["{\"error\":{\"message\":\"forbidden key\"}}".to_string()],
    }];
    let server = MockServer::start(turns).await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let error = match provider.stream(base_request()).await {
        Ok(_) => panic!("a 403 response must not succeed"),
        Err(error) => error,
    };
    match &error {
        ProviderError::Auth { message } => assert!(
            message.contains("forbidden key"),
            "expected response body excerpt, got: {message}"
        ),
        other => panic!("expected ProviderError::Auth, got {other:?}"),
    }
    assert_eq!(server.requests().len(), 1, "403 must not be retried");
}

#[tokio::test]
async fn retryable_failures_stop_after_three_retries() {
    let server = MockServer::from_cassette("retry_exhausted_503.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let error = match provider.stream(base_request()).await {
        Ok(_) => panic!("four 503 responses must fail"),
        Err(error) => error,
    };
    match &error {
        ProviderError::Http { status, .. } => assert_eq!(*status, 503),
        other => panic!("expected ProviderError::Http 503, got {other:?}"),
    }
    assert_eq!(
        server.requests().len(),
        4,
        "initial attempt plus three retries"
    );
}

#[tokio::test]
async fn retry_can_succeed_on_the_fourth_attempt() {
    let overloaded = CassetteTurn {
        status: 503,
        headers: HashMap::new(),
        sse_frames: vec!["{\"error\":{\"message\":\"overloaded\"}}".to_string()],
    };
    let success = CassetteTurn {
        status: 200,
        headers: HashMap::from([(
            "content-type".to_string(),
            "text/event-stream".to_string(),
        )]),
        sse_frames: vec![
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"fourth attempt\"},\"finish_reason\":null}]}\n\n"
                .to_string(),
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
                .to_string(),
            "data: [DONE]\n\n".to_string(),
        ],
    };
    let server = MockServer::start(vec![
        overloaded.clone(),
        overloaded.clone(),
        overloaded,
        success,
    ])
    .await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);
    assert_eq!(
        chunks,
        vec![
            &StreamChunk::TextDelta("fourth attempt".to_string()),
            &StreamChunk::Done {
                stop_reason: "stop".to_string(),
            },
        ]
    );
    assert_eq!(
        server.requests().len(),
        4,
        "the fourth attempt (initial + three retries) may succeed"
    );
}

#[tokio::test]
async fn quota_exhaustion_ends_chat_and_responses_without_replaying_or_echoing() {
    for endpoint in ["v1", "responses"] {
        for code in ["insufficient_quota", "billing_error", "usage_not_included"] {
            let turn = CassetteTurn {
                status: 429,
                headers: HashMap::from([("retry-after".into(), "0".into())]),
                sse_frames: vec![
                    json!({"error":{"type":"rate_limit_error", "code":code, "message":"PRIVATE"}})
                        .to_string(),
                ],
            };
            let server = MockServer::start(vec![turn; 2]).await;
            let provider = provider(&format!("{}/{endpoint}", server.base_url));
            for request in [base_request(), media_request(false)] {
                let Err(error) = provider.stream(request).await else {
                    panic!("quota exhaustion must stop the request")
                };
                assert!(!error.is_retryable());
                assert!(error.to_string().contains("quota exhausted"), "{error:?}");
                assert!(!error.to_string().contains("PRIVATE"));
            }
            assert_eq!(server.requests().len(), 2);
        }
    }
}

#[tokio::test]
async fn quota_stream_failures_keep_usage_and_never_confirm_staged_work() {
    let error = json!({"code":"insufficient_quota","message":"PRIVATE"});
    let value = json!({"error":error,"usage":{"prompt_tokens":13,"completion_tokens":3}});
    let chat = |name: &str| CassetteTurn {
        status: 200,
        headers: HashMap::new(),
        sse_frames: vec![
            format!("{name}data: {value}\n\n"),
            "data: [DONE]\n\n".into(),
        ],
    };
    let responses = responses_turn(vec![json!({
        "type":"response.failed",
        "response":{"status":"failed","error":error,"usage":{"input_tokens":13,"output_tokens":3}}
    })]);
    for (endpoint, turn) in [
        ("v1", chat("")),
        ("v1", chat("event: error\n")),
        ("responses", responses),
    ] {
        let server = MockServer::start(vec![turn]).await;
        let items = collect_chunks(
            &provider(&format!("{}/{endpoint}", server.base_url)),
            media_request(false),
        )
        .await;
        assert!(
            matches!(items.as_slice(),[Ok(StreamChunk::Usage(u)),Err(ProviderError::Stream{message})]
            if u.input_tokens==13 && u.output_tokens==3 && message.contains("quota exhausted")),
            "{items:?}"
        );
        assert!(!format!("{items:?}").contains("PRIVATE"));
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn rate_limit_exhaustion_returns_rate_limited_error() {
    let limited = CassetteTurn {
        status: 429,
        headers: HashMap::from([
            ("content-type".to_string(), "application/json".to_string()),
            ("retry-after".to_string(), "0".to_string()),
        ]),
        sse_frames: vec!["{\"error\":{\"message\":\"still limited\"}}".to_string()],
    };
    let server = MockServer::start(vec![
        limited.clone(),
        limited.clone(),
        limited.clone(),
        limited,
    ])
    .await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let error = match provider.stream(base_request()).await {
        Ok(_) => panic!("four 429 responses must fail"),
        Err(error) => error,
    };
    match &error {
        ProviderError::RateLimited {
            message,
            retry_after,
        } => {
            assert!(message.contains("still limited"), "got: {message}");
            assert_eq!(*retry_after, Some(Duration::ZERO));
        }
        other => panic!("expected ProviderError::RateLimited, got {other:?}"),
    }
    assert_eq!(error.status(), Some(429));
    assert_eq!(
        server.requests().len(),
        4,
        "initial attempt plus three retries"
    );
}

#[tokio::test]
async fn mid_stream_provider_error_is_surfaced_without_retry() {
    let server = MockServer::from_cassette("mid_stream_error.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let stream = provider
        .stream(base_request())
        .await
        .expect("stream should start");
    let items: Vec<Result<StreamChunk, ProviderError>> = stream.collect().await;

    assert_eq!(items.len(), 2, "unexpected stream items: {items:?}");
    assert_eq!(
        items[0].as_ref().expect("text delta"),
        &StreamChunk::TextDelta("Partial output before failure.".to_string())
    );
    let error = match &items[1] {
        Err(ProviderError::Stream { message }) => message,
        other => panic!("expected ProviderError::Stream, got {other:?}"),
    };
    assert!(
        error.contains("upstream exploded"),
        "expected provider error detail, got: {error}"
    );
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Ok(StreamChunk::Done { .. }))),
        "a mid-stream error must never be followed by a fake Done"
    );
    assert_eq!(
        server.requests().len(),
        1,
        "must not retry after a chunk was already yielded"
    );
    assert!(
        !error.contains("test-key"),
        "API key must not leak into stream errors"
    );
}

#[tokio::test]
async fn malformed_json_in_stream_maps_to_decode_error() {
    let server = MockServer::from_cassette("malformed_json.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    assert_eq!(items.len(), 2, "unexpected stream items: {items:?}");
    assert_eq!(
        items[0].as_ref().expect("text delta"),
        &StreamChunk::TextDelta("before malformed".to_string())
    );
    match &items[1] {
        Err(ProviderError::Decode { message }) => assert!(
            message.contains("malformed JSON"),
            "expected decode diagnostic, got: {message}"
        ),
        other => panic!("expected ProviderError::Decode, got {other:?}"),
    }
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Ok(StreamChunk::Done { .. }))),
        "malformed JSON must not produce a fake Done"
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn chat_error_without_a_message_never_prints_unrelated_fields_or_retries() {
    for named in [false, true] {
        for (error, expected) in [
            (json!("capacity exhausted"), "capacity exhausted"),
            (
                json!({"message":null,"code":429,"detail":"private-field"}),
                "429",
            ),
            (
                json!({"message":"   ","detail":"private-field"}),
                "OpenAI Chat stream error",
            ),
            (
                json!({"request":{"prompt":"private-field"}}),
                "OpenAI Chat stream error",
            ),
            (json!(["private-field"]), "OpenAI Chat stream error"),
            (
                json!({"code":"rate_limit_exceeded","message":"Back off"}),
                "rate_limit_exceeded",
            ),
            (
                json!({"message":"remote\u{1b}[2Jmessage\u{202e}","type":"busy"}),
                "remote",
            ),
            (
                json!({"message":format!("{}test-key","ą".repeat(508))}),
                "[redacted]",
            ),
            (
                json!({"code":"private-field".repeat(400)}),
                "OpenAI Chat stream error",
            ),
        ] {
            let frame = json!({"error":error,"debug":"private-field","usage":{"prompt_tokens":11,"completion_tokens":7}});
            let server = MockServer::start(vec![CassetteTurn {
                status: 200,
                headers: HashMap::from([("content-type".into(), "text/event-stream".into())]),
                sse_frames: vec![
                    format!(
                        "{}data: {frame}\n\n",
                        if named { "event: error\n" } else { "" }
                    ),
                    "data: [DONE]\n\n".into(),
                ],
            }])
            .await;
            let chunks = collect_chunks(&provider(&server.base_url), base_request()).await;
            let [Ok(StreamChunk::Usage(usage)), Err(ProviderError::Stream { message })] =
                chunks.as_slice()
            else {
                panic!("expected usage followed by just a stream error: {chunks:?}")
            };
            assert_eq!((usage.input_tokens, usage.output_tokens), (11, 7));
            assert!(
                message.contains(expected),
                "{named} expected {expected:?}, got {message:?}"
            );
            assert!(!message.contains("private-field") && !message.contains("test-"));
            assert!(!message.contains('\u{202e}') && !message.chars().any(char::is_control));
            assert!(message.chars().count() < 600);
            assert_eq!(server.requests().len(), 1);
        }
    }
}

#[tokio::test]
async fn named_chat_errors_use_public_details_without_falling_back_to_json() {
    for (payload, expected) in [
        ("service unavailable", "service unavailable"),
        (
            r#"{"message":"Try again","input":"private-field"}"#,
            "Try again",
        ),
        (
            r#"{"error":{"message":"Try later"},"message":"private-field"}"#,
            "Try later",
        ),
        (
            r#"{"error":{},"message":"private-field"}"#,
            "OpenAI Chat stream error",
        ),
        (
            r#"{"metadata":"private-field"}"#,
            "OpenAI Chat stream error",
        ),
        (r#"{"message":"private-field""#, "no details"),
        ("", "no details"),
    ] {
        let server = MockServer::start(vec![CassetteTurn {
            status: 200,
            headers: HashMap::from([("content-type".into(), "text/event-stream".into())]),
            sse_frames: vec![
                format!("event: error\ndata: {payload}\n\n"),
                "data: [DONE]\n\n".into(),
            ],
        }])
        .await;
        let chunks = collect_chunks(&provider(&server.base_url), base_request()).await;
        assert!(
            matches!(chunks.as_slice(), [Err(ProviderError::Stream{message})] if message.contains(expected)&& !message.contains("private-field")),
            "{payload:?}: {chunks:?}"
        );
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn sse_error_event_maps_to_stream_error() {
    let turns = vec![CassetteTurn {
        status: 200,
        headers: HashMap::from([(
            "content-type".to_string(),
            "text/event-stream".to_string(),
        )]),
        sse_frames: vec![
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n"
                .to_string(),
            "event: error\ndata: {\"message\":\"overloaded from event\",\"type\":\"server_error\"}\n\n"
                .to_string(),
        ],
    }];
    let server = MockServer::start(turns).await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    assert_eq!(items.len(), 2, "unexpected stream items: {items:?}");
    assert_eq!(
        items[0].as_ref().expect("text delta"),
        &StreamChunk::TextDelta("partial".to_string())
    );
    match &items[1] {
        Err(ProviderError::Stream { message }) => {
            assert!(message.contains("overloaded from event"), "got: {message}");
        }
        other => panic!("expected ProviderError::Stream, got {other:?}"),
    }
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn error_messages_redact_the_api_key() {
    let turns = vec![CassetteTurn {
        status: 400,
        headers: HashMap::from([("content-type".to_string(), "application/json".to_string())]),
        sse_frames: vec![
            "{\"error\":{\"message\":\"request rejected for key test-key\"}}".to_string(),
        ],
    }];
    let server = MockServer::start(turns).await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let error = match provider.stream(base_request()).await {
        Ok(_) => panic!("a 400 response must fail"),
        Err(error) => error,
    };
    let rendered = error.to_string();
    assert!(
        !rendered.contains("test-key"),
        "API key leaked into error: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "expected redaction marker in error: {rendered}"
    );
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn truncated_stream_surfaces_stream_error_and_no_done() {
    let server = MockServer::from_cassette("truncated_stream.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    assert_eq!(items.len(), 2, "unexpected stream items: {items:?}");
    assert_eq!(
        items[0].as_ref().expect("text delta"),
        &StreamChunk::TextDelta("Cut off mid-sentence".to_string())
    );
    match &items[1] {
        Err(ProviderError::Stream { message }) => assert!(
            message.contains("ended before completion"),
            "expected truncation diagnostic, got: {message}"
        ),
        other => panic!("expected ProviderError::Stream, got {other:?}"),
    }
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, Ok(StreamChunk::Done { .. }))),
        "truncated streams must never fabricate Done"
    );
    assert_eq!(
        server.requests().len(),
        1,
        "a truncated stream is not retried"
    );
}

#[tokio::test]
async fn clean_eof_after_finish_reason_emits_usage_and_done() {
    let server = MockServer::from_cassette("clean_eof_after_finish.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);
    assert_eq!(chunks.len(), 3, "unexpected chunks: {chunks:?}");
    assert_eq!(
        chunks[0],
        &StreamChunk::TextDelta("Finished without done sentinel.".to_string())
    );
    assert_eq!(
        chunks[1],
        &StreamChunk::Usage(TokenUsage {
            input_tokens: 7,
            output_tokens: 2,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
        })
    );
    assert_eq!(
        chunks[2],
        &StreamChunk::Done {
            stop_reason: "length".to_string(),
        },
        "the provider's raw finish_reason is preserved"
    );
    assert_eq!(server.requests().len(), 1);
}

// =============================================================================
// 6. Forward compatibility
// =============================================================================

#[tokio::test]
async fn forward_compatible_stream_ignores_unknown_fields_and_shapes() {
    let server = MockServer::from_cassette("forward_compat.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let items = collect_chunks(&provider, base_request()).await;
    let chunks = ok_chunks(&items);
    assert_eq!(
        chunks,
        vec![
            &StreamChunk::TextDelta("Hi".to_string()),
            &StreamChunk::TextDelta(" there".to_string()),
            &StreamChunk::Usage(TokenUsage {
                input_tokens: 9,
                output_tokens: 3,
                cache_read_tokens: 1,
                cache_write_tokens: 0,
            }),
            &StreamChunk::Done {
                stop_reason: "stop".to_string(),
            },
        ],
        "unknown keys, chunk shapes and events must be ignored"
    );
    assert_eq!(server.requests().len(), 1);
}

// =============================================================================
// Dropping the stream cancels the HTTP request
// =============================================================================

#[tokio::test]
async fn dropping_the_stream_cancels_the_in_flight_request() {
    let (base_url, disconnected) = start_hold_open_server().await;
    let provider = provider(&format!("{}/v1", base_url));
    let mut stream = provider
        .stream(base_request())
        .await
        .expect("stream should start");
    let first = stream
        .next()
        .await
        .expect("first chunk")
        .expect("first chunk should be ok");
    assert_eq!(first, StreamChunk::TextDelta("hold".to_string()));

    drop(stream);
    tokio::time::timeout(Duration::from_secs(3), disconnected)
        .await
        .expect("timed out waiting for the server to observe the closed connection")
        .expect("hold-open server dropped its disconnect signal");
}

/// Accepts one request, writes one SSE frame, then holds the connection until
/// the client closes it (signalled through the returned receiver).
async fn start_hold_open_server() -> (String, oneshot::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind hold-open listener");
    let address = listener.local_addr().expect("hold-open listener address");
    let (disconnected_tx, disconnected_rx) = oneshot::channel();
    tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        if read_request(&mut socket).await.is_none() {
            return;
        }
        let head =
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
        if socket.write_all(head.as_bytes()).await.is_err() {
            let _ = disconnected_tx.send(());
            return;
        }
        let frame = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hold\"},\"finish_reason\":null}]}\n\n";
        if socket.write_all(frame.as_bytes()).await.is_err() {
            let _ = disconnected_tx.send(());
            return;
        }
        if socket.flush().await.is_err() {
            let _ = disconnected_tx.send(());
            return;
        }
        let mut discard = [0u8; 64];
        loop {
            match socket.read(&mut discard).await {
                Ok(0) | Err(_) => {
                    let _ = disconnected_tx.send(());
                    break;
                }
                Ok(_) => {}
            }
        }
    });
    (format!("http://{address}"), disconnected_rx)
}

// =============================================================================
// T75 — tool-result images over loopback
// =============================================================================

#[tokio::test]
async fn loopback_request_carries_tool_result_image_as_tool_text_plus_user_image_message() {
    let server = MockServer::from_cassette("basic_text.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url));
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    let mut request = base_request();
    request.messages = vec![
        Message::text(Uuid::from_u128(1), Role::User, "screenshot the page", 1_000),
        Message {
            id: Uuid::from_u128(2),
            session_id: Uuid::nil(),
            role: Role::Assistant,
            parts: vec![MessagePart::tool_call(
                "call_shot",
                "browser_screenshot",
                json!({}),
            )],
            created_at: 1_001,
        },
        Message {
            id: Uuid::from_u128(3),
            session_id: Uuid::nil(),
            role: Role::Tool,
            parts: vec![MessagePart::tool_result_with_images(
                "call_shot",
                "browser_screenshot",
                "Screenshot of Fixture (http://127.0.0.1:4180/fixture.html) — 800×600, attached as tool-result image.",
                false,
                false,
                vec![ToolResultImage {
                    media_type: "image/png".to_owned(),
                    data: png.to_owned(),
                    name: Some("browser-screenshot.png".to_owned()),
                }],
            )],
            created_at: 1_002,
        },
    ];

    let items = collect_chunks(&provider, request).await;
    let chunks = ok_chunks(&items);
    assert!(
        chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::Done { .. })),
        "stream completes: {chunks:?}"
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let messages = requests[0].body["messages"]
        .as_array()
        .expect("messages array");
    let roles: Vec<&str> = messages
        .iter()
        .map(|message| message["role"].as_str().expect("role"))
        .collect();
    assert_eq!(roles, vec!["system", "user", "assistant", "tool", "user"]);
    assert_eq!(
        messages[3]["content"],
        "Screenshot of Fixture (http://127.0.0.1:4180/fixture.html) — 800×600, attached as tool-result image.\n[image attached: browser-screenshot.png]"
    );
    assert_eq!(messages[3]["tool_call_id"], "call_shot");
    let synthetic = messages[4]["content"]
        .as_array()
        .expect("user content parts");
    assert_eq!(synthetic.len(), 2);
    assert_eq!(
        synthetic[1]["image_url"]["url"],
        format!("data:image/png;base64,{png}")
    );
}

#[tokio::test]
async fn openai_compat_refuses_redirects_even_after_a_retryable_response() {
    let target = MockServer::start(Vec::new()).await;
    for status in [307, 308] {
        let origin = MockServer::start(vec![
            CassetteTurn {
                status: 503,
                headers: HashMap::new(),
                sse_frames: Vec::new(),
            },
            CassetteTurn {
                status,
                headers: HashMap::from([(
                    "Location".to_owned(),
                    format!("{}/private?secret=location-key", target.base_url),
                )]),
                sse_frames: vec!["private response body".to_owned()],
            },
        ])
        .await;
        let error = match provider(&origin.base_url).stream(base_request()).await {
            Err(error) => error,
            Ok(_) => panic!("redirect must fail before opening the stream"),
        };
        assert!(matches!(error,ProviderError::Http{status:s,..} if s==status));
        assert!(!error.is_retryable());
        assert!(!error.to_string().contains("location-key"));
        assert!(!error.to_string().contains("private"));
        assert_eq!(origin.requests().len(), 2);
        assert!(target.requests().is_empty());
    }
}

#[test]
fn provider_debug_output_omits_api_key_and_endpoint_secrets() {
    let config = OpenAiCompatConfig {
        base_url: "https://example.invalid/?secret=endpoint-value".into(),
        api_key: "key-value".into(),
    };
    let rendered = format!("{config:?}");
    assert!(!rendered.contains("key-value"));
    assert!(!rendered.contains("endpoint-value"));
}

async fn replay_deltas(deltas: Vec<Value>) -> Vec<Result<StreamChunk, ProviderError>> {
    let mut sse_frames: Vec<_> = deltas
        .into_iter()
        .map(|delta| {
            let payload = json!({"choices":[{"index":0,"delta":delta}]});
            format!("data: {payload}\n\n")
        })
        .collect();
    sse_frames.push("data: [DONE]\n\n".to_owned());
    let server = MockServer::start(vec![CassetteTurn {
        status: 200,
        headers: HashMap::from([("content-type".into(), "text/event-stream".into())]),
        sse_frames,
    }])
    .await;
    collect_chunks(&provider(&server.base_url), base_request()).await
}

#[tokio::test]
async fn chat_content_arrays_preserve_order_without_opaque_fields_or_duplicate_reasoning() {
    let chunks = replay_deltas(vec![
        json!({"content":[
            {"type":"text","text":"before"},
            {"type":"thinking","thinking":[
                {"type":"text","text":"Caf"},
                {"type":"encrypted","text":"PRIVATE-inner"},
                {"text":"é"}
            ],"signature":"PRIVATE-signature"},
            {"type":"redacted_thinking","text":"PRIVATE-redacted"},
            {"type":"reasoning.encrypted","text":"PRIVATE-key","data":"PRIVATE-body"},
            {"type":"output_text","text":"first"}
        ], "reasoning_content":"duplicate", "reasoning_details":[
            {"type":"reasoning.text","text":"duplicate"}
        ]}),
        json!({"content":[{"type":"thinking","thinking":"again"}]}),
        json!({"content":[{"type":"thinking","thinking":[{"type":"text","text":"!"}]}]}),
        json!({"content":" last"}),
    ])
    .await;
    let chunks = ok_chunks(&chunks);
    assert_eq!(
        chunks
            .iter()
            .filter(|chunk| matches!(chunk, StreamChunk::ProviderReplay(_)))
            .count(),
        2,
        "one private origin per thinking run"
    );
    assert!(!serde_json::to_string(&chunks).unwrap().contains("PRIVATE"));
    assert_eq!(
        chunks
            .into_iter()
            .filter(|chunk| !matches!(chunk, StreamChunk::ProviderReplay(_)))
            .cloned()
            .collect::<Vec<_>>(),
        vec![
            StreamChunk::TextDelta("before".into()),
            StreamChunk::ReasoningDelta("Caf".into()),
            StreamChunk::ReasoningDelta("é".into()),
            StreamChunk::TextDelta("first".into()),
            StreamChunk::ReasoningDelta("again".into()),
            StreamChunk::ReasoningDelta("!".into()),
            StreamChunk::TextDelta(" last".into()),
            StreamChunk::Done {
                stop_reason: "stop".into()
            },
        ]
    );
}

#[tokio::test]
async fn chat_typed_refusals_take_precedence_over_aliases_and_do_not_emit_opaque_units() {
    let chunks = replay_deltas(vec![json!({"content":[
            {"type":"refusal","refusal":"Unavailable."},
            {"type":"future","text":"must not appear"},
            {"type":"thinking","thinking":[{"type":"encrypted","data":"SECRET"}]}
        ],"refusal":"duplicate"})])
    .await;
    assert_eq!(
        ok_chunks(&chunks),
        vec![
            &StreamChunk::TextDelta("Unavailable.".into()),
            &StreamChunk::Done {
                stop_reason: "refusal".into()
            }
        ]
    );
}

#[tokio::test]
async fn chat_late_content_and_tools_fail_closed_but_keep_trailing_usage() {
    for late in [
        json!({"content":[{"type":"text","text":"late"}]}),
        json!({"content":[{"type":"thinking","thinking":"late"}]}),
        json!({"tool_calls":[{"index":0,"id":"late","function":{"name":"edit","arguments":"{}"}}]}),
    ] {
        let server = MockServer::start(vec![CassetteTurn {
            status: 200,
            headers: HashMap::new(),
            sse_frames: vec![
                "data: {\"choices\":[{\"delta\":{\"content\":\"first\"},\"finish_reason\":\"stop\"}]}\n\n".into(),
                format!("data: {}\n\n", json!({"choices":[{"delta":late}]})),
                "data: {\"usage\":{\"completion_tokens\":7},\"choices\":[]}\n\ndata: [DONE]\n\n".into(),
            ],
        }]).await;
        let result = collect_chunks(&provider(&server.base_url), base_request()).await;
        assert!(
            matches!(result.as_slice(), [
            Ok(StreamChunk::TextDelta(text)),
            Ok(StreamChunk::Usage(usage)),
            Err(ProviderError::Stream { message })
        ] if text == "first" && usage.output_tokens == 7 && !message.contains("late")),
            "{result:?}"
        );
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn custom_google_chat_route_keeps_its_effort_and_ignores_native_signatures() {
    let delta = json!({"choices":[{
        "delta":{"tool_calls":[{
            "index":0,"id":"c_1","function":{"name":"list","arguments":"{}"},
            "extra_content":{"google":{"thought_signature":"proxy-private"}}
        }]},
        "finish_reason":"tool_calls"
    }]});
    let server = MockServer::start(vec![CassetteTurn {
        status: 200,
        headers: HashMap::new(),
        sse_frames: vec![format!("data: {delta}\n\ndata: [DONE]\n\n")],
    }])
    .await;
    let client =
        provider(&format!("{}/v1beta/openai/", server.base_url)).with_provider_id("google");
    let mut req = base_request();
    req.model_id = "gemini-4-neon".into();
    req.reasoning_effort = Some(ReasoningEffort::Max);
    req.messages.push(Message::new(
        Uuid::nil(),
        Role::Assistant,
        vec![
            MessagePart::tool_call("c_old", "list", json!({})),
            MessagePart::ProviderReplay(opencode_core::ProviderReplay {
                provider: "google_chat".into(),
                data: json!({"signatures":{"c_old":"saved-private"},"tag":"untrusted"}),
            }),
        ],
        1234,
    ));
    let items = collect_chunks(&client, req).await;
    let chunks = ok_chunks(&items);
    assert!(chunks
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::ToolCallStart {call_id,..} if call_id=="c_1")));
    assert!(!chunks
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::ProviderReplay(_))));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1beta/openai/chat/completions");
    assert_eq!(requests[0].body["reasoning_effort"], "max");
    assert_eq!(
        requests[0].body["messages"][2]["tool_calls"][0]["id"],
        "c_old"
    );
    assert!(!requests[0].body.to_string().contains("saved-private"));
}

#[tokio::test]
async fn sparse_parallel_ids_survive_unindexed_and_reordered_updates() {
    let chunks=replay_deltas(vec![
        json!({"tool_calls":[{"id":"a","function":{"name":"read","arguments":"{"}}]}),
        json!({"tool_calls":[{"id":"b","function":{"name":"list","arguments":"{"}}]}),
        json!({"tool_calls":[{"id":"b","function":{"arguments":"}"}},{"id":"a","function":{"arguments":"\"path\":\"x\"}"}}]}),
    ]).await;
    assert_eq!(
        chunks,
        vec![
            Ok(StreamChunk::ToolCallStart {
                call_id: "a".into(),
                name: "read".into()
            }),
            Ok(StreamChunk::ToolCallArgsDelta {
                call_id: "a".into(),
                delta: "{".into()
            }),
            Ok(StreamChunk::ToolCallStart {
                call_id: "b".into(),
                name: "list".into()
            }),
            Ok(StreamChunk::ToolCallArgsDelta {
                call_id: "b".into(),
                delta: "{".into()
            }),
            Ok(StreamChunk::ToolCallArgsDelta {
                call_id: "b".into(),
                delta: "}".into()
            }),
            Ok(StreamChunk::ToolCallArgsDelta {
                call_id: "a".into(),
                delta: "\"path\":\"x\"}".into()
            }),
            Ok(StreamChunk::Done {
                stop_reason: "stop".into()
            })
        ]
    );
}

#[tokio::test]
async fn a_started_tool_cannot_be_rebound_or_move_to_another_index() {
    for change in [
        json!({"index":0,"id":"different"}),
        json!({"index":0,"function":{"name":"write","arguments":"{}"}}),
        json!({"index":1,"id":"first","function":{"name":"read"}}),
    ] {
        let items = replay_deltas(vec![
            json!({"tool_calls":[{"index":0,"id":"first","function":{"name":"read"}}]}),
            json!({"tool_calls":[change]}),
        ])
        .await;
        assert!(
            matches!(
                items.as_slice(),
                [
                    Ok(StreamChunk::ToolCallStart { .. }),
                    Err(ProviderError::Stream { .. })
                ]
            ),
            "{items:?}"
        );
    }
}

#[tokio::test]
async fn scalar_stream_ignores_late_signed_text_and_summary_echoes() {
    for field in ["reasoning", "reasoning_content", "reasoning_text"] {
        let items=replay_deltas(vec![
            json!({(field):"Reason "}),
            json!({(field):"once.", "reasoning_details":[{"type":"reasoning.text","text":"Reason once."}]}),
            json!({"reasoning_details":[
                {"type":"reasoning.text","text":"Reason once.","signature":"PRIVATE"},
                {"type":"summary","summary":"duplicate"},
                {"type":"reasoning.summary","summary":"duplicate"},
            ]}),
            json!({"content":"Answer."}),
        ]).await;
        assert_eq!(
            items,
            vec![
                Ok(StreamChunk::ReasoningDelta("Reason ".into())),
                Ok(StreamChunk::ReasoningDelta("once.".into())),
                Ok(StreamChunk::TextDelta("Answer.".into())),
                Ok(StreamChunk::Done {
                    stop_reason: "stop".into()
                }),
            ]
        );
    }
    let items=replay_deltas(vec![
        json!({"reasoning_content":"", "reasoning_details":[{"type":"summary","summary":"Start."}]}),
        json!({"reasoning_details":[{"type":"reasoning.text","text":"End."}]}),
        json!({"content":"OK"}),
    ]).await;
    assert_eq!(
        items,
        vec![
            Ok(StreamChunk::ReasoningDelta("Start.".into())),
            Ok(StreamChunk::ReasoningDelta("End.".into())),
            Ok(StreamChunk::TextDelta("OK".into())),
            Ok(StreamChunk::Done {
                stop_reason: "stop".into()
            }),
        ]
    );
}

#[tokio::test]
async fn reasoning_fields_are_deduplicated_and_refusal_text_is_visible() {
    let chunks=replay_deltas(vec![
        json!({"reasoning_details":[{"type":"reasoning.summary","summary":"One."},{"type":"reasoning.encrypted","data":"opaque"}]}),
        json!({"reasoning":"Two.","reasoning_text":"duplicate"}),
        json!({"reasoning_text":"Three."}),
        json!({"reasoning_content":"Four.","reasoning_details":[{"type":"summary","summary":"duplicate"}]}),
        json!({"reasoning_details":[{"type":"reasoning.text","text":"Five."}],"reasoning":"duplicate"}),
        json!({"refusal":"Not available."}),
    ]).await;
    let expected: Vec<_> = ["One.", "Two.", "Three.", "Four.", "Five."]
        .into_iter()
        .map(|s| Ok(StreamChunk::ReasoningDelta(s.into())))
        .chain([
            Ok(StreamChunk::TextDelta("Not available.".into())),
            Ok(StreamChunk::Done {
                stop_reason: "refusal".into(),
            }),
        ])
        .collect();
    assert_eq!(chunks, expected);
}

fn responses_turn(frames: Vec<Value>) -> CassetteTurn {
    CassetteTurn {
        status: 200,
        headers: HashMap::new(),
        sse_frames: frames
            .into_iter()
            .map(|event| {
                format!(
                    "event: {}\r\ndata: {event}\r\n\r\n",
                    event["type"].as_str().unwrap()
                )
            })
            .collect(),
    }
}

#[tokio::test]
async fn native_openai_route_respects_bare_and_explicit_chat_overrides() {
    let mut turns = load_cassette("basic_text.jsonl");
    assert_eq!(turns.len(), 2, "one Chat response per override");
    turns.push(responses_turn(vec![json!({
        "type":"response.completed",
        "response":{"status":"completed","output":[
            {"type":"message","id":"msg_a","role":"assistant","content":[{"type":"output_text","text":"Hello, world!"}]}
        ]}
    })]));
    let server = MockServer::start(turns).await;
    for route in ["/v1/", "/v1/chat/completions/", "/v1/responses/"] {
        let client = provider(&format!("{}{route}", server.base_url)).with_provider_id("openai");
        let mut req = base_request();
        req.model_id = "gpt-6.1-terra".to_owned();
        req.reasoning_effort = Some(ReasoningEffort::High);
        req.tools.push(ToolDefinition::new(
            "read",
            "read a file",
            json!({"type":"object"}),
        ));
        let items = collect_chunks(&client, req).await;
        assert!(matches!(
            ok_chunks(&items).last(),
            Some(StreamChunk::Done { .. })
        ));
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.body["model"], "gpt-6.1-terra");
        assert_eq!(request.body["stream"], true);
        assert!(request.body.get("service_tier").is_none());
    }
    for request in &requests[..2] {
        assert_eq!(request.path, "/v1/chat/completions");
        assert!(request.body["messages"].is_array());
        assert_eq!(request.body["reasoning_effort"], "high");
        assert_eq!(request.body["tools"][0]["function"]["name"], "read");
        assert!(request.body.get("input").is_none());
    }
    let native = &requests[2];
    assert_eq!(native.path, "/v1/responses");
    assert_eq!(native.body["store"], false);
    assert!(native.body["input"].is_array());
    assert_eq!(native.body["reasoning"]["effort"], "high");
    assert_eq!(native.body["tools"][0]["name"], "read");
    assert!(native.body.get("messages").is_none());
}

#[tokio::test]
async fn explicit_responses_endpoint_retries_and_round_trips_function_items() {
    let server = MockServer::start(vec![
        parse_cassette_turn(r#"{"status":429,"headers":{"retry-after-ms":"0"}}"#,"retry"),
        responses_turn(vec![
            json!({"type":"response.output_text.delta","delta":"Checking","output_index":0,"content_index":0,"item_id":"msg_a"}),
            json!({"type":"response.completed","response":{"id":"resp_a","status":"completed","output":[
                {"type":"message","id":"msg_a","role":"assistant","content":[{"type":"output_text","text":"Checking."}]},
                {"type":"function_call","id":"fc_b","call_id":"call_1","name":"read","arguments":"{}","status":"completed"}
            ]}}),
        ]),
        responses_turn(vec![json!({"type":"response.completed","response":{"status":"completed","output":[
            {"type":"message","id":"msg_b","role":"assistant","content":[{"type":"output_text","text":"Finished"}]}
        ]}})]),
    ]).await;
    let p = provider(&format!("{}/v1/responses/", server.base_url));
    let mut req = base_request();
    req.tools.push(ToolDefinition::new(
        "read",
        "read a file",
        json!({"type":"object"}),
    ));
    req.reasoning_effort = Some(ReasoningEffort::Medium);
    req.messages[0].parts.extend([
        MessagePart::Image {
            media_type: "image/png".into(),
            data: "AQ==".into(),
            name: None,
        },
        MessagePart::Document {
            media_type: "application/pdf".into(),
            data: "Ag==".into(),
            name: Some("doc.pdf".into()),
        },
    ]);
    let items = collect_chunks(&p, req.clone()).await;
    let chunks = ok_chunks(&items);
    assert_eq!(
        chunks
            .iter()
            .filter_map(|c| if let StreamChunk::TextDelta(t) = c {
                Some(t.as_str())
            } else {
                None
            })
            .collect::<String>(),
        "Checking."
    );
    assert!(chunks.iter().any(|c|matches!(c,StreamChunk::ToolCallStart{call_id,name} if call_id=="call_1" && name=="read")));
    assert!(
        matches!(chunks.last(),Some(StreamChunk::Done{stop_reason}) if stop_reason=="tool_calls")
    );
    req.messages.extend([
        Message::new(
            Uuid::nil(),
            Role::Assistant,
            vec![
                MessagePart::reasoning("private summary", None),
                MessagePart::text("Checking."),
                MessagePart::tool_call("call_1", "read", json!({})),
            ],
            1001,
        ),
        Message::new(
            Uuid::nil(),
            Role::Tool,
            vec![MessagePart::tool_result(
                "call_1", "read", "ok", false, false,
            )],
            1002,
        ),
    ]);
    let items = collect_chunks(&p, req).await;
    assert!(matches!(ok_chunks(&items)[0],StreamChunk::TextDelta(text) if text=="Finished"));
    let recorded = server.requests();
    assert_eq!(recorded.len(), 3);
    assert!(recorded
        .iter()
        .all(|r| r.path == "/v1/responses" && r.method == "POST"));
    assert_eq!(recorded[0].body, recorded[1].body);
    let body = &recorded[2].body;
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert_eq!(body["max_output_tokens"], 128);
    assert_eq!(body["reasoning"]["effort"], "medium");
    assert_eq!(body["instructions"], "You are a concise test assistant.");
    assert_eq!(body["tools"][0]["name"], "read");
    assert_eq!(body["tools"][0]["strict"], false);
    assert_eq!(
        body["input"],
        json!([
            {"role":"user","content":[
                {"type":"input_text","text":"Say hello."},
                {"type":"input_image","image_url":"data:image/png;base64,AQ=="},
                {"type":"input_file","filename":"doc.pdf","file_data":"data:application/pdf;base64,Ag=="}
            ]},
            {"role":"assistant","content":"Checking."},
            {"type":"function_call","call_id":"call_1","name":"read","arguments":"{}"},
            {"type":"function_call_output","call_id":"call_1","output":"ok"}
        ])
    );
    for key in [
        "messages",
        "previous_response_id",
        "stream_options",
        "max_tokens",
    ] {
        assert!(body.get(key).is_none());
    }
}

#[tokio::test]
async fn responses_http_requires_consistent_sse_and_json_before_releasing_a_sparse_call() {
    let call = json!({
        "type":"function_call","id":"fc","call_id":"call_1","name":"write",
        "arguments":"{\"path\":\"PRIVATE\"}","status":"completed","error":null
    });
    let completed = json!({"type":"response.completed","response":{
        "status":"completed","finish_reason":"function_call",
        "usage":{"input_tokens":12,"output_tokens":6},"output":[call]
    }});
    for (prefix, confirmed) in [
        ("", true),
        ("event: message\r\n", true),
        ("event: response.completed\r\n", true),
        ("event: response.failed\r\n", false),
        ("event:  response.cancelled\r\n", false),
        ("event: response.incomplete\r\n", false),
        ("event: response.output_item.done\r\n", false),
    ] {
        let mut turn = responses_turn(vec![
            json!({"type":"response.output_item.done","item":call}),
        ]);
        turn.sse_frames
            .push(format!("{prefix}data: {completed}\r\n\r\n"));
        let server = MockServer::start(vec![turn]).await;
        let chunks = collect_chunks(
            &provider(&format!("{}/responses", server.base_url)),
            base_request(),
        )
        .await;
        assert_eq!(server.requests().len(), 1);
        assert!(chunks
            .iter()
            .any(|chunk| matches!(chunk, Ok(StreamChunk::Usage(u))
            if u.input_tokens == 12 && u.output_tokens == 6)));
        if confirmed {
            let chunks = ok_chunks(&chunks);
            assert_eq!(chunks.iter().filter(|c| matches!(c, StreamChunk::ToolCallStart { call_id, .. } if call_id == "call_1")).count(), 1);
            assert!(
                matches!(chunks.last(), Some(StreamChunk::Done { stop_reason }) if stop_reason == "tool_calls")
            );
        } else {
            assert!(
                matches!(
                    chunks.as_slice(),
                    [Ok(StreamChunk::Usage(_)), Err(ProviderError::Stream { .. })]
                ),
                "{prefix} {chunks:?}"
            );
            assert!(!format!("{chunks:?}").contains("PRIVATE"));
        }
    }
}

#[tokio::test]
async fn responses_http_rejects_foreign_output_and_charges_before_or_during_decode() {
    let call = json!({"type":"function_call","id":"fc","call_id":"call_1",
        "name":"write","arguments":"{}","status":"completed"});
    for event in ["response.failed", "response.completed"] {
        let mut turn = responses_turn(vec![
            json!({"type":"response.output_item.done","response_id":"original","item":call}),
        ]);
        let foreign = json!({"type":"response.completed","response":{
            "id":"foreign","status":"completed","usage":{"input_tokens":12,"output_tokens":6},
            "output":[call]
        }});
        turn.sse_frames
            .push(format!("event: {event}\r\ndata: {foreign}\r\n\r\n"));
        let server = MockServer::start(vec![turn]).await;
        let chunks = collect_chunks(
            &provider(&format!("{}/responses", server.base_url)),
            base_request(),
        )
        .await;
        assert!(
            matches!(chunks.as_slice(), [Err(ProviderError::Stream { .. })]),
            "{chunks:?}"
        );
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn responses_rejects_truncated_tool_turn_even_with_chat_done_sentinel() {
    for sentinel in [false, true] {
        let mut turn = responses_turn(vec![
            json!({"type":"response.output_item.done","output_index":0,
            "item":{"type":"function_call","id":"fc_b","call_id":"call_1","name":"write","arguments":"{}","status":"completed"}}),
        ]);
        if sentinel {
            turn.sse_frames.push("data: [DONE]\n\n".into());
        }
        let server = MockServer::start(vec![turn]).await;
        let items = collect_chunks(
            &provider(&format!("{}/responses", server.base_url)),
            base_request(),
        )
        .await;
        assert!(
            matches!(items.as_slice(),[Err(ProviderError::Stream{message})] if message.contains("Responses")),
            "{items:?}"
        );
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn responses_preserve_interleaved_summaries_empty_reasoning_phases_and_call_order() {
    let first = json!([
        {"id":"rs_1","type":"reasoning","encrypted_content":"proof_1","summary":[
            {"type":"summary_text","text":"Café."},{"type":"summary_text","text":" Next."}
        ]},
        {"id":"msg_1","type":"message","role":"assistant","phase":"commentary","status":"completed","content":[
            {"type":"output_text","text":"Checking."}
        ]},
        {"id":"fc_1","type":"function_call","call_id":"call_a","name":"read","arguments":"{}","status":"completed"},
        {"id":"rs_2","type":"reasoning","encrypted_content":"proof_2","summary":[]},
        {"id":"fc_2","type":"function_call","call_id":"call_b","name":"read","arguments":"{}","status":"completed"}
    ]);
    let server = MockServer::start(vec![
        responses_turn(vec![
            json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_1","encrypted_content":null}}),
            json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":0,"delta":"Caf"}),
            json!({"type":"response.output_text.delta","output_index":1,"item_id":"msg_1","delta":"Checking"}),
            json!({"type":"response.reasoning_summary_text.delta","item_id":"rs_1","summary_index":1,"delta":" Next."}),
            json!({"type":"response.reasoning_summary_part.done","item_id":"rs_1","summary_index":0,"part":{"type":"summary_text","text":"Café."}}),
            json!({"type":"response.output_item.done","output_index":0,"item":first[0]}),
            json!({"type":"response.output_item.done","output_index":4,"item":first[4]}),
            json!({"type":"response.completed","response":{"status":"completed","output":first}}),
        ]),
        responses_turn(vec![json!({"type":"response.completed","response":{"status":"completed","output":[]}})]),
    ]).await;
    let p = provider(&format!("{}/v1/responses", server.base_url));
    let mut req = base_request();
    let session = Uuid::new_v4();
    req.messages[0].session_id = session;
    let chunks = collect_chunks(&p, req.clone()).await;
    assert!(!format!("{chunks:?}").contains("proof_"));
    let mut parts = Vec::new();
    let mut seen_calls = Vec::new();
    for c in ok_chunks(&chunks) {
        match c {
            StreamChunk::ReasoningDelta(delta) => parts.push(MessagePart::reasoning(delta, None)),
            StreamChunk::TextDelta(delta) => parts.push(MessagePart::text(delta)),
            StreamChunk::ProviderReplay(meta) => {
                let record = serde_json::to_string(&meta).unwrap();
                for secret in ["test-key", "Checking", "Café", " Next.", &server.base_url] {
                    assert!(!record.contains(secret));
                }
                parts.push(MessagePart::ProviderReplay(meta.clone()));
            }
            StreamChunk::ToolCallStart { call_id, .. } => seen_calls.push(call_id.as_str()),
            StreamChunk::ReasoningSignature(_) => panic!("not an Anthropic signature"),
            _ => {}
        }
    }
    assert_eq!(seen_calls, ["call_a", "call_b"]);
    assert_eq!(
        parts
            .iter()
            .filter(|part| matches!(part, MessagePart::ProviderReplay(_)))
            .count(),
        1
    );
    let tool_call = |id: &&str| MessagePart::tool_call(*id, "read", json!({}));
    parts.extend(seen_calls.iter().map(tool_call));
    req.messages
        .push(Message::new(session, Role::Assistant, parts, 1001));
    for id in seen_calls {
        req.messages.push(Message::new(
            session,
            Role::Tool,
            vec![MessagePart::tool_result(id, "read", "ok", false, false)],
            1002,
        ));
    }
    ok_chunks(&collect_chunks(&p, req).await);
    let recorded = server.requests();
    let body = &recorded[1].body;
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    let input = body["input"].as_array().unwrap();
    assert_eq!(&input[1..6], first.as_array().unwrap());
    assert_eq!(input[6]["call_id"], "call_a");
    assert_eq!(input[7]["call_id"], "call_b");
    assert_eq!(input.len(), 8);
}

#[tokio::test]
async fn responses_native_items_are_bound_to_route_model_credential_and_unchanged_content() {
    let turn = responses_turn(vec![
        json!({"type":"response.completed","response":{"output":[
            {"id":"rs_test","type":"reasoning","encrypted_content":"private-proof","summary":[{"type":"summary_text","text":"private-summary"}]},
            {"id":"msg_test","type":"message","phase":"final_answer","content":[{"type":"output_text","text":"visible"}]}
        ]}}),
    ]);
    let server = MockServer::start(vec![turn; 9]).await;
    let route = format!("{}/v1/responses", server.base_url);
    let client = provider(&route);
    let mut req = base_request();
    let session = Uuid::new_v4();
    req.messages[0].session_id = session;
    let output = collect_chunks(&client, req.clone()).await;
    let replay = ok_chunks(&output)
        .into_iter()
        .find_map(|c| match c {
            StreamChunk::ProviderReplay(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    req.messages.push(Message::new(
        session,
        Role::Assistant,
        vec![
            MessagePart::reasoning("private-summary", None),
            MessagePart::text("visible"),
            MessagePart::ProviderReplay(replay),
        ],
        1001,
    ));
    ok_chunks(&collect_chunks(&client, req.clone()).await);
    let changed_model = CompletionRequest {
        model_id: "other".to_owned(),
        ..req.clone()
    };
    ok_chunks(&collect_chunks(&client, changed_model).await);
    for other in [
        provider(&format!("{}/another/responses", server.base_url)),
        provider(&route).with_provider_id("other"),
        OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: route,
            api_key: "new-key".into(),
        }),
    ] {
        ok_chunks(&collect_chunks(&other, req.clone()).await);
    }
    let mut edited = req.clone();
    edited.messages[1].parts[1] = MessagePart::text("edited");
    ok_chunks(&collect_chunks(&client, edited).await);
    let mut corrupt = req.clone();
    let MessagePart::ProviderReplay(record) = &mut corrupt.messages[1].parts[2] else {
        panic!("missing replay record")
    };
    record.data["items"][0][1]["encrypted"] = json!("tamper");
    ok_chunks(&collect_chunks(&client, corrupt).await);
    // A Chat Completions route uses a different wire dialect. Inspect its
    // request even though this stub sends a Responses-shaped reply.
    let _ = collect_chunks(&provider(&server.base_url), req).await;
    let recorded = server.requests();
    assert_eq!(recorded.len(), 9);
    assert_eq!(
        recorded[1].body["input"][1]["encrypted_content"],
        "private-proof"
    );
    assert_eq!(recorded[1].body["input"][2]["phase"], "final_answer");
    for request in &recorded[2..] {
        let raw = request.body.to_string();
        for marker in [
            "private-proof",
            "private-summary",
            "rs_test",
            "msg_test",
            "tamper",
        ] {
            assert!(!raw.contains(marker), "leaked {marker}");
        }
        assert!(raw.contains("visible") || raw.contains("edited"));
    }
    assert_eq!(recorded[6].body["input"][1]["content"], "edited");
}

#[tokio::test]
async fn encrypted_rejections_obey_veto_and_omit_provider_echoes_without_masking_context_limits() {
    const REJECTED: &str = "invalid_encrypted_content";
    let first = responses_turn(vec![
        json!({"type":"response.completed","response":{"output":[
            {"type":"reasoning","id":"rs_1","encrypted_content":"private-proof","summary":[]},
            {"type":"message","id":"msg_1","content":[{"type":"output_text","text":"Done."}]}
        ]}}),
    ]);
    let mut turns = vec![first];
    let cases = [
        (REJECTED, "private-proof", None, Some(REJECTED)),
        (
            REJECTED,
            "private-proof",
            Some(("x-should-retry", "false")),
            None,
        ),
        (
            REJECTED,
            "private-proof",
            Some(("retry-after", "120")),
            None,
        ),
        (
            "bad_field",
            "invalid_encrypted_content private-proof",
            None,
            None,
        ),
        (
            "bad_field",
            "too many images private-proof",
            None,
            Some("Too many images"),
        ),
        (
            "context_length_exceeded",
            "private-proof",
            None,
            Some("context_length_exceeded"),
        ),
    ];
    for (code, message, header, _) in cases {
        turns.push(CassetteTurn {
            status: 400,
            headers: header
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            sse_frames: vec![json!({"error":{"code":code,"message":message}}).to_string()],
        });
    }
    let server = MockServer::start(turns).await;
    let client = provider(&format!("{}/responses", server.base_url));
    let mut req = base_request();
    let session = Uuid::new_v4();
    req.messages[0].session_id = session;
    let initial = collect_chunks(&client, req.clone()).await;
    let replay = ok_chunks(&initial)
        .into_iter()
        .find_map(|c| match c {
            StreamChunk::ProviderReplay(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    req.messages.push(Message::new(
        session,
        Role::Assistant,
        vec![
            MessagePart::text("Done."),
            MessagePart::ProviderReplay(replay),
        ],
        1001,
    ));
    for (_, _, _, expected) in cases {
        let Err(ProviderError::Http {
            status: 400,
            message,
            ..
        }) = client.stream(req.clone()).await
        else {
            panic!("must surface each pre-stream rejection to the runner");
        };
        assert!(!message.contains("private-proof"));
        match expected {
            Some(expected) => assert_eq!(message, expected),
            None => assert!(!message.contains(REJECTED)),
        }
    }
    assert_eq!(server.requests().len(), 1 + cases.len());
}

fn media_request(tool: bool) -> CompletionRequest {
    let mut request = base_request();
    if tool {
        let screenshot =
            ToolResultImage::new("image/png", "iVBORw0KGgo=", Some("PRIVATE.png".into()));
        request.messages.push(Message::new(
            Uuid::nil(),
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "call",
                "screenshot",
                "",
                false,
                false,
                vec![screenshot],
            )],
            1001,
        ));
    } else {
        request.messages[0].parts.push(MessagePart::document(
            "application/pdf",
            "JVBERi0xLjQK",
            Some("PRIVATE.pdf".into()),
        ));
    }
    request
}

async fn media_failure(
    provider: &OpenAiCompatProvider,
    request: CompletionRequest,
) -> ProviderError {
    let Err(error) = provider.stream(request).await else {
        panic!("expected a pre-stream rejection");
    };
    assert!(!format!("{error:?} {error}").contains("PRIVATE"));
    error
}

#[tokio::test]
async fn first_media_turn_hides_http_echoes_and_keeps_only_actionable_limits() {
    for (status, body, expected) in [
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
        (422, "too many PDFs PRIVATE", "Too many documents"),
        (413, "PRIVATE", "Request body too large"),
        (401, "PRIVATE", "Authentication failed"),
        (402, "PRIVATE", "Payment required"),
        (415, "PRIVATE", "attachment format"),
        (
            400,
            "max_tokens must be less than PRIVATE",
            "output token budget",
        ),
        (400, "password-protected PRIVATE", "password-protected"),
        (
            400,
            "context_length_exceeded PRIVATE",
            "context_length_exceeded",
        ),
        (
            400,
            r#"{"input":"context_length_exceeded PRIVATE"#,
            "attachments",
        ),
        (400, "PRIVATE", "attachments"),
    ] {
        let turn = CassetteTurn {
            status,
            headers: HashMap::from([("X-Provider-Details".into(), "PRIVATE".into())]),
            sse_frames: vec![body.into()],
        };
        let server = MockServer::start(vec![turn.clone(), turn]).await;
        for (suffix, tool) in [("", false), ("/responses", true)] {
            let client = provider(&format!("{}{suffix}", server.base_url));
            let error = media_failure(&client, media_request(tool)).await;
            assert!(error.to_string().contains(expected), "{error}");
        }
        assert_eq!(server.requests().len(), 2);
    }
}

#[tokio::test]
async fn private_media_preserves_explicit_veto_and_does_not_enable_reasoning_repairs() {
    let server = MockServer::start(vec![
        CassetteTurn {
            status: 413,
            headers: HashMap::from([("X-Should-Retry".into(), "false".into())]),
            sse_frames: vec!["PRIVATE".into()],
        },
        CassetteTurn {
            status: 400,
            headers: HashMap::new(),
            sse_frames: vec![json!({"error":{
                "code":"invalid_encrypted_content","message":"PRIVATE"
            }})
            .to_string()],
        },
    ])
    .await;
    let client = provider(&format!("{}/responses", server.base_url));
    let veto = media_failure(&client, media_request(false)).await;
    assert!(matches!(veto, ProviderError::Other(_)));
    assert!(veto.to_string().contains("HTTP 413"));
    let unrelated = media_failure(&client, media_request(false)).await;
    assert_eq!(unrelated.status(), Some(400));
    assert!(!unrelated.to_string().contains("invalid_encrypted_content"));
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn paid_pdf_ambiguity_never_retries_and_hides_parsed_annotations() {
    let annotated = json!({"error":{
        "message":"PRIVATE",
        "metadata":{"file_annotations":[{"type":"file","file":{"content":"PRIVATE"}}]}
    }})
    .to_string();
    for (id, status, body) in [
        ("openrouter", 502, annotated.as_str()),
        ("openrouter", 503, "PRIVATE"),
        ("mistral", 500, ""),
        ("custom-relay", 529, annotated.as_str()),
        (
            "custom-relay",
            502,
            r#"{"error":{"metadata":{"file_annotations":"PRIVATE"#,
        ),
        ("custom-relay", 429, annotated.as_str()),
    ] {
        let server = MockServer::start(vec![CassetteTurn {
            status,
            headers: HashMap::from([("X-Should-Retry".into(), "true".into())]),
            sse_frames: vec![body.into()],
        }])
        .await;
        let client = provider(&server.base_url).with_provider_id(id);
        let err = media_failure(&client, media_request(false)).await;
        assert_eq!(err.status(), Some(status));
        assert!(err.to_string().contains("billed"));
        assert_eq!(server.requests().len(), 1);
    }

    let server = MockServer::start(vec![CassetteTurn {
        status: 413,
        headers: HashMap::new(),
        sse_frames: vec![annotated],
    }])
    .await;
    let err = media_failure(&provider(&server.base_url), media_request(false)).await;
    assert!(matches!(err, ProviderError::Other(_)));
    assert!(err.to_string().contains("HTTP 413"));
    assert!(err.to_string().contains("billed"));
}

#[tokio::test]
async fn interrupted_document_upload_avoids_implicit_ocr_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (finish, mut finished) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let mut submissions = 0;
        loop {
            let mut socket = tokio::select! {
                _ = &mut finished => break,
                accepted = listener.accept() => accepted.unwrap().0,
            };
            if read_request(&mut socket).await.is_some() {
                submissions += 1;
            }
            // Close after the body arrives, before sending response headers.
        }
        submissions
    });
    let client = provider(&format!("http://{address}")).with_provider_id("openrouter");
    let err = media_failure(&client, media_request(false)).await;
    finish.send(()).unwrap();
    assert_eq!(task.await.unwrap(), 1);
    assert!(matches!(err, ProviderError::Transport { .. }));
    assert!(err.to_string().contains("billed"));
}

#[tokio::test]
async fn ordinary_image_and_custom_document_failures_keep_normal_bounded_retries() {
    for (id, tool) in [("openrouter", true), ("openrouter-proxy", false)] {
        let server = MockServer::start(vec![
            CassetteTurn {
                status: 502,
                headers: HashMap::new(),
                sse_frames: vec!["PRIVATE".into()],
            },
            CassetteTurn {
                status: 400,
                headers: HashMap::new(),
                sse_frames: vec!["PRIVATE".into()],
            },
        ])
        .await;
        let client = provider(&server.base_url).with_provider_id(id);
        let err = media_failure(&client, media_request(tool)).await;
        assert_eq!(err.status(), Some(400));
        assert_eq!(server.requests().len(), 2);
    }
}

#[tokio::test]
async fn media_stream_errors_never_echo_sse_fields_or_bad_json() {
    for (suffix, tool, frame) in [
        ("", false, "event: error\ndata: PRIVATE\n\n"),
        ("", true, "data: {\"error\":{\"message\":\"PRIVATE\"}}\n\n"),
        ("", false, "data: {\"error\":\"PRIVATE\"\n\n"),
        ("/responses", true, "event: error\ndata: PRIVATE\n\n"),
    ] {
        let server = MockServer::start(vec![CassetteTurn {
            status: 200,
            headers: HashMap::new(),
            sse_frames: vec![frame.to_owned()],
        }])
        .await;
        let client = provider(&format!("{}{suffix}", server.base_url));
        let items = collect_chunks(&client, media_request(tool)).await;
        assert!(matches!(items.as_slice(), [Err(_)]), "{items:?}");
        assert!(!format!("{items:?}").contains("PRIVATE"));
        assert_eq!(server.requests().len(), 1);
    }
}

#[tokio::test]
async fn reused_parallel_chat_index_tracks_newest_header_and_stable_ids_independently() {
    let chunks=replay_deltas(vec![
        json!({"tool_calls":[{"index":0,"id":"paris","function":{"name":"lookup","arguments":"{\"city\":\"Paris\"}"}}]}),
        json!({"tool_calls":[{"index":0,"id":"london","function":{"name":"lookup","arguments":"{\"city\":\""}}]}),
        // A real index 1 must not collide with a new call at index 0.
        json!({"tool_calls":[{"index":1,"id":"extra","function":{"name":"time","arguments":"{"}}]}),
        json!({"tool_calls":[{"index":0,"id":"paris","function":{"arguments":" "}}]}),
        json!({"tool_calls":[{"index":0,"function":{"arguments":"London\"}"}},{"index":1,"function":{"arguments":"}"}}]}),
        json!({"tool_calls":[{"index":0,"id":"third","function":{"name":"time","arguments":"{"}}]}),
        json!({"tool_calls":[{"function":{"arguments":"}"}}]}),
    ]).await;
    let start = |id: &str, name: &str| {
        Ok(StreamChunk::ToolCallStart {
            call_id: id.into(),
            name: name.into(),
        })
    };
    let arg = |id: &str, delta: &str| {
        Ok(StreamChunk::ToolCallArgsDelta {
            call_id: id.into(),
            delta: delta.into(),
        })
    };
    assert_eq!(
        chunks,
        vec![
            start("paris", "lookup"),
            arg("paris", r#"{"city":"Paris"}"#),
            start("london", "lookup"),
            arg("london", r#"{"city":""#),
            start("extra", "time"),
            arg("extra", "{"),
            arg("paris", " "),
            arg("london", r#"London"}"#),
            arg("extra", "}"),
            start("third", "time"),
            arg("third", "{"),
            arg("third", "}"),
            Ok(StreamChunk::Done {
                stop_reason: "stop".into()
            })
        ]
    );
}

#[tokio::test]
async fn repeated_wire_indices_never_authorize_an_ambiguous_replacement() {
    for item in [
        json!({"index":0,"id":"new","function":{"arguments":"{}"}}),
        json!({"index":0,"id":"new","function":{"name":"write","arguments":{"path":"private"}}}),
        json!({"index":0,"id":"new","type":"unknown","function":{"name":"write"}}),
        json!({"index":0,"id":"first","function":{"name":"write"}}),
        json!({"index":1,"id":"second","function":{"name":"read"}}),
    ] {
        let chunks=replay_deltas(vec![
            json!({"tool_calls":[{"index":0,"id":"first","function":{"name":"read","arguments":"{}"}},
                {"index":0,"id":"second","function":{"name":"read","arguments":"{}"}}]}),
            json!({"tool_calls":[item]}),
        ]).await;
        assert!(
            matches!(chunks.last(), Some(Err(ProviderError::Stream { .. }))),
            "{chunks:?}"
        );
        assert_eq!(chunks.len(), 5, "{chunks:?}");
        assert!(!format!("{chunks:?}").contains("private"));
    }
}

#[tokio::test]
async fn local_strict_templates_coalesce_users_and_bridge_finished_batches_in_order() {
    let session = Uuid::new_v4();
    for (model, strict) in [
        ("mistral:latest", true),
        ("mistralai/Devstral-2", true),
        ("notmistral", false),
    ] {
        let server = MockServer::from_cassette("basic_text.jsonl").await;
        let mut request = base_request();
        request.model_id = model.into();
        request.messages = vec![
            Message::text(session, Role::User, "One", 1),
            Message::text(session, Role::User, "Two", 2),
            Message::new(
                session,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("a", "read", json!({})),
                    MessagePart::tool_call("b", "read", json!({})),
                ],
                3,
            ),
            Message::new(
                session,
                Role::Tool,
                vec![
                    MessagePart::tool_result_with_images(
                        "a",
                        "read",
                        "Preview",
                        false,
                        false,
                        vec![ToolResultImage::new("image/png", "AQ==", None)],
                    ),
                    MessagePart::tool_result("b", "read", "Failed", true, false),
                ],
                4,
            ),
            Message::text(session, Role::User, "Follow up", 5),
            Message::new(
                session,
                Role::User,
                vec![MessagePart::document("application/pdf", "JVBERi0=", None)],
                6,
            ),
        ];
        let chunks = collect_chunks(&provider(&server.base_url), request).await;
        assert!(
            matches!(chunks.last(), Some(Ok(StreamChunk::Done { .. }))),
            "{chunks:?}"
        );
        let requests = server.requests();
        let rows = requests[0].body["messages"].as_array().unwrap();
        let roles = rows
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect::<Vec<_>>();
        if strict {
            assert_eq!(
                roles,
                [
                    "system",
                    "user",
                    "assistant",
                    "tool",
                    "tool",
                    "assistant",
                    "user"
                ]
            );
            assert_eq!(rows[1]["content"], "One\nTwo");
            assert_eq!(rows[3]["tool_call_id"], "a");
            assert_eq!(rows[4]["tool_call_id"], "b");
            assert_eq!(rows[5]["content"], "Tool results received.");
            let parts = rows[6]["content"].as_array().unwrap();
            assert_eq!(parts.len(), 4);
            assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AQ==");
            assert_eq!(parts[2]["text"], "Follow up");
            assert_eq!(
                parts[3]["file"]["file_data"],
                "data:application/pdf;base64,JVBERi0="
            );
        } else {
            assert_eq!(
                roles,
                [
                    "system",
                    "user",
                    "user",
                    "assistant",
                    "tool",
                    "tool",
                    "user",
                    "user",
                    "user"
                ]
            );
        }
    }
}

#[tokio::test]
async fn gateway_aliases_change_only_explicit_wire_names_and_keep_literal_slashes() {
    for (local, remote) in [
        ("lan/org/model:v1", "org/model:v1"),
        ("lan/lan/org/model:v1", "lan/org/model:v1"),
        ("lan/unchanged", "lan/unchanged"),
    ] {
        let server = MockServer::from_cassette("basic_text.jsonl").await;
        let client = provider(&format!("{}/v1", server.base_url))
            .with_provider_id("lan")
            .with_model_aliases(
                &[
                    ("lan/org/model:v1".to_owned(), "org/model:v1".to_owned()),
                    (
                        "lan/lan/org/model:v1".to_owned(),
                        "lan/org/model:v1".to_owned(),
                    ),
                ]
                .into(),
            );
        let mut request = base_request();
        request.model_id = local.into();
        assert!(!client.supports_fast_mode(local));
        assert!(client.native_compactor(local).is_none());
        assert!(!client.uses_direct_pricing("lan"));
        assert!(matches!(
            client.stream_fast(request.clone()).await,
            Err(ProviderError::Unsupported { .. })
        ));
        assert_eq!(ok_chunks(&collect_chunks(&client, request).await).len(), 5);
        let calls = server.requests();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].body["model"], remote);
        assert!(calls[0].body.get("service_tier").is_none());
        assert_eq!(calls[0].headers["authorization"], "Bearer test-key");
    }
}

#[tokio::test]
async fn keyless_local_chat_and_responses_omit_the_setup_placeholder_on_every_attempt() {
    for responses in [false, true] {
        for key in ["local-no-key", "real-local-credential"] {
            let mut turns = vec![CassetteTurn {
                status: 503,
                headers: HashMap::from([("retry-after".into(), "0".into())]),
                sse_frames: vec![],
            }];
            if responses {
                turns.push(responses_turn(vec![json!({
                    "type":"response.completed", "response":{"status":"completed","output":[]}
                })]));
            } else {
                turns.extend(load_cassette("basic_text.jsonl"));
            }
            let server = MockServer::start(turns).await;
            let path = if responses {
                "/v1/responses"
            } else {
                "/v1/chat/completions"
            };
            let client = OpenAiCompatProvider::with_responses_transport(
                OpenAiCompatConfig {
                    base_url: format!("{}{path}", server.base_url),
                    api_key: key.into(),
                },
                vec![],
                true,
            )
            .with_provider_id("lab")
            .with_retry_policy(fast_retry_policy());
            let mut request = base_request();
            request.messages[0].session_id = Uuid::new_v4();
            ok_chunks(&collect_chunks(&client, request).await);
            let sent = server.requests();
            assert_eq!(sent.len(), 2);
            for post in sent {
                assert_eq!(post.path, path);
                assert_eq!(post.method, "POST");
                assert!(!post.headers.contains_key("upgrade"));
                assert!(!post.headers.contains_key("x-api-key"));
                assert!(!post.body.to_string().contains(key));
                if key == "local-no-key" {
                    assert!(!post.headers.contains_key("authorization"));
                } else {
                    assert_eq!(post.headers["authorization"], format!("Bearer {key}"));
                }
            }
        }
    }
}

#[tokio::test]
async fn gateway_aliases_cannot_enable_a_native_route_or_rebind_a_different_provider() {
    let server = MockServer::from_cassette("basic_text.jsonl").await;
    for (id, local, remote) in [("lan", "other/foo", "foo"), ("lan", "lan/foo", "bar")] {
        let client = provider(&server.base_url)
            .with_provider_id(id)
            .with_model_aliases(&[(local.into(), remote.into())].into());
        let mut request = base_request();
        request.model_id = local.into();
        assert!(matches!(
            client.stream(request).await,
            Err(ProviderError::Unsupported { .. })
        ));
    }
    assert!(server.requests().is_empty());
}

// A configured compatible gateway may finish ordinary text with the SSE
// sentinel alone. It is not sufficient to authorize a requested action.
mod gateway_dispatch {
    use super::*;
    use opencode_core::agent::{
        AgentError, AgentRunner, AgentRunnerConfig, InMemoryMessageStore, MessageStore,
    };
    use opencode_core::{ModelSpec, PermissionAction, Tool, ToolContext, ToolError, ToolOutput};

    #[derive(Default)]
    struct Record(Mutex<Vec<Value>>);

    #[async_trait::async_trait]
    impl Tool for Record {
        fn name(&self) -> &str {
            "record"
        }
        fn definition(&self) -> ToolDefinition {
            ToolDefinition::new(
                "record",
                "Remember the exact argument",
                json!({"type":"object","properties":{"n":{"type":"integer"}}}),
            )
        }
        fn permission_action(&self) -> Option<PermissionAction> {
            None
        }
        async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
            ctx.ensure_writable()?;
            self.0.lock().unwrap().push(args);
            Ok(ToolOutput::text("observed"))
        }
    }

    #[tokio::test]
    async fn responses_private_items_follow_the_exact_sqlite_session_and_previous_message() {
        use opencode_core::agent::ImageAttachment;
        use opencode_storage::repository::{NewSession, SqliteRepository};

        let turn = |output: Value| {
            responses_turn(vec![json!({
                "type":"response.completed","response":{"status":"completed","output":output},
            })])
        };
        let mut turns = vec![
            turn(json!([
                {"type":"reasoning","id":"rs_first","encrypted_content":"private-first","summary":[]},
                {"type":"function_call","id":"fc_read","call_id":"call_1","name":"record","arguments":"{\"n\":7}","status":"completed"}
            ])),
            turn(json!([
                {"type":"reasoning","id":"rs_second","encrypted_content":"private-second","summary":[]},
                {"type":"message","id":"msg_final","phase":"final_answer","content":[{"type":"output_text","text":"Done."}]}
            ])),
        ];
        turns.extend(std::iter::repeat_n(turn(json!([])), 8));
        let server = MockServer::start(turns).await;
        let adapter = Arc::new(
            provider(&format!("{}/v1/responses", server.base_url)).with_provider_id("lab"),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let store = Arc::new(SqliteRepository::open(&path).unwrap());
        let id = store
            .create_session(&NewSession::new("/project", "local"))
            .unwrap()
            .id;
        let recorder = Arc::new(Record::default());
        let model: ModelSpec = serde_json::from_value(json!({
            "id":"local","provider":"lab","context_window":100000,"max_output":1024
        }))
        .unwrap();
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(id, adapter.clone(), model, "test", store.clone())
                .with_tools(vec![recorder.clone()])
                .with_max_steps_per_turn(2),
        );
        runner
            .run_turn_with_images(
                "Observe once",
                vec![ImageAttachment {
                    media_type: "image/png".to_owned(),
                    data: "iVBORw0KGgo=".to_owned(),
                    name: Some("item.png".into()),
                }],
            )
            .await
            .unwrap();
        drop(runner);
        drop(store);
        let repo = SqliteRepository::open(&path).unwrap();
        let source = repo.get_session(id).unwrap().unwrap();
        let fork = repo
            .fork_session_copy(&source, "fork", None, false)
            .unwrap();
        let rows = repo.load_messages(id).unwrap();
        assert_eq!(rows.len(), 4);
        assert!(rows
            .iter()
            .all(|row| !row.id.is_nil() && row.session_id == id));
        let mut request = base_request();
        request.model_id = "local".to_owned();
        request.tools.push(recorder.definition());
        let mut mismatches = Vec::new();
        for change in [
            "reopen", "fork", "mixed", "nil", "text", "image", "id", "result",
        ] {
            request.messages = rows.clone();
            match change {
                "reopen" => {}
                "fork" => {
                    request.messages = repo.load_messages(fork.session.id).unwrap();
                    assert!(rows.iter().zip(&request.messages).all(|(original, copy)| {
                        original.session_id != copy.session_id && original.id != copy.id
                    }));
                }
                "mixed" => request.messages[3].session_id = fork.session.id,
                "nil" => request
                    .messages
                    .iter_mut()
                    .for_each(|row| row.session_id = Uuid::nil()),
                "text" | "image" | "id" => {
                    request.messages.truncate(3);
                    let user = &mut request.messages[0];
                    if change == "id" {
                        user.id = Uuid::new_v4();
                    } else {
                        let mut changed = false;
                        for part in &mut user.parts {
                            match part {
                                MessagePart::Text { text } if change == "text" => {
                                    *text = "Changed task".into()
                                }
                                MessagePart::Image { data, .. } if change == "image" => {
                                    *data = "iVBORw0KGgox".into()
                                }
                                _ => continue,
                            }
                            changed = true;
                        }
                        assert!(changed);
                    }
                }
                "result" => {
                    let MessagePart::ToolResult { output, .. } = &mut request.messages[2].parts[0]
                    else {
                        panic!("missing saved tool result");
                    };
                    *output = "changed result".into();
                }
                _ => unreachable!(),
            }
            ok_chunks(&collect_chunks(&adapter, request.clone()).await);
            let recorded = server.requests();
            let body = recorded.last().unwrap().body.to_string();
            assert!(body.contains("call_1") && body.contains("function_call_output"));
            assert!(body.contains(if change == "result" {
                "changed result"
            } else {
                "observed"
            }));
            if request.messages.len() == 4 {
                assert!(body.contains("Done."));
            }
            let first = matches!(change, "reopen" | "result");
            let second = change == "reopen";
            if body.contains("private-first") != first
                || body.contains("fc_read") != first
                || body.contains("private-second") != second
                || body.contains("final_answer") != second
            {
                mismatches.push(change);
            }
        }
        assert_eq!(server.requests().len(), 10);
        assert_eq!(*recorder.0.lock().unwrap(), vec![json!({"n":7})]);
        assert_eq!(repo.load_messages(id).unwrap(), rows);
        assert!(
            mismatches.is_empty(),
            "wrong native history after {mismatches:?}"
        );
    }

    #[tokio::test]
    async fn gpt_54_mini_replays_image_and_pdf_through_a_responses_tool_turn() {
        use opencode_core::agent::{DocumentAttachment, ImageAttachment, UserAttachment};

        const PNG: &str = concat!(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAA",
            "C0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=",
        );
        const PDF: &str = "JVBERi0xLjQKJSVFT0YK";
        let turn = |output: Value| {
            responses_turn(vec![json!({
                "type":"response.completed","response":{"status":"completed","output":output},
            })])
        };
        let server = MockServer::start(vec![
            turn(json!([
                {"type":"function_call","id":"fc_a","call_id":"call_1","name":"record","arguments":"{\"n\":7}","status":"completed"}
            ])),
            turn(json!([
                {"type":"message","id":"msg_final","role":"assistant","content":[{"type":"output_text","text":"Done."}]}
            ])),
        ]).await;
        let adapter =
            provider(&format!("{}/v1/responses", server.base_url)).with_provider_id("openai");
        let model: ModelSpec = serde_json::from_value(json!({
            "id":"gpt-5.4-mini","provider":"openai","context_window":400_000,"max_output":128_000,
            "supports_thinking":true
        }))
        .unwrap();
        let record = Arc::new(Record::default());
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(
                Uuid::from_u128(54),
                Arc::new(adapter),
                model,
                "Test",
                Arc::new(InMemoryMessageStore::new()),
            )
            .with_tools(vec![record.clone()])
            .with_max_steps_per_turn(2)
            .with_temperature(Some(0.35))
            .with_reasoning_effort(Some(ReasoningEffort::XHigh)),
        );
        runner
            .run_turn_with_attachments(
                "Observe once",
                vec![
                    UserAttachment::Image(ImageAttachment {
                        media_type: "image/png".into(),
                        data: PNG.into(),
                        name: None,
                    }),
                    UserAttachment::Document(DocumentAttachment {
                        media_type: "application/pdf".into(),
                        data: PDF.into(),
                        name: Some("page.pdf".into()),
                    }),
                ],
            )
            .await
            .unwrap();
        assert_eq!(*record.0.lock().unwrap(), vec![json!({"n":7})]);
        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.path, "/v1/responses");
            assert_eq!(request.method, "POST");
            let body = &request.body;
            assert_eq!(body["model"], "gpt-5.4-mini");
            assert_eq!(body["store"], false);
            assert_eq!(body["stream"], true);
            assert_eq!(body["max_output_tokens"], 128_000);
            assert_eq!(body["reasoning"]["effort"], "xhigh");
            assert_eq!(body["tools"][0]["name"], "record");
            assert_eq!(body["tools"][0]["type"], "function");
            assert_eq!(body["tools"][0]["strict"], false);
            for key in ["temperature", "service_tier", "max_tokens", "messages"] {
                assert!(body.get(key).is_none(), "{key}");
            }
            assert_eq!(
                body["input"][0]["content"],
                json!([
                    {"type":"input_text","text":"Observe once"},
                    {"type":"input_image","image_url":format!("data:image/png;base64,{PNG}")},
                    {"type":"input_file","filename":"page.pdf","file_data":format!("data:application/pdf;base64,{PDF}")}
                ])
            );
        }
        assert!(requests[1].body["input"]
            .as_array()
            .unwrap()
            .contains(&json!({
                "type":"function_call_output","call_id":"call_1","output":"observed"
            })));
    }

    fn replay_runner(
        session: Uuid,
        adapter: Arc<OpenAiCompatProvider>,
        store: Arc<InMemoryMessageStore>,
        recorder: Arc<Record>,
    ) -> AgentRunner {
        let model: ModelSpec = serde_json::from_value(json!({
            "id":"local","provider":"lab","context_window":100000,"max_output":1024
        }))
        .unwrap();
        AgentRunner::new(
            AgentRunnerConfig::new(session, adapter, model, "test", store)
                .with_tools(vec![recorder])
                .with_max_steps_per_turn(4),
        )
    }

    const REPLAY_CODE: &str = "invalid_encrypted_content";

    #[tokio::test]
    async fn responses_withheld_replay_cannot_be_retried_by_a_plaintext_rejection() {
        for status in [400, 422] {
            let first = responses_turn(vec![json!({"type":"response.completed","response":{
                "output":[
                    {"type":"reasoning","id":"rs_1","encrypted_content":"private-proof","summary":[]},
                    {"type":"message","id":"msg_1","content":[{"type":"output_text","text":"Done."}]}
                ]
            }})]);
            let rejection = CassetteTurn {
                status,
                headers: HashMap::new(),
                sse_frames: vec![format!(" \t{REPLAY_CODE}\r\n")],
            };
            let server = MockServer::start(vec![first.clone(), rejection, first]).await;
            let adapter = Arc::new(
                provider(&format!("{}/v1/responses", server.base_url)).with_provider_id("lab"),
            );
            let session = Uuid::new_v4();
            let store = Arc::new(InMemoryMessageStore::new());
            let mut request = base_request();
            request.model_id = "local".into();
            request.messages[0].session_id = session;
            let chunks = collect_chunks(&adapter, request.clone()).await;
            let replay = ok_chunks(&chunks)
                .into_iter()
                .find_map(|chunk| match chunk {
                    StreamChunk::ProviderReplay(record) => Some(record.clone()),
                    _ => None,
                })
                .unwrap();
            // The row still contains a real receipt, but the changed prompt
            // prevents the adapter from sending any private history.
            request.messages[0].parts = vec![MessagePart::text("Changed task")];
            store.save_message(&request.messages[0]).unwrap();
            store
                .save_message(&Message::new(
                    session,
                    Role::Assistant,
                    vec![
                        MessagePart::text("Done."),
                        MessagePart::ProviderReplay(replay),
                    ],
                    1001,
                ))
                .unwrap();
            let recorder = Arc::new(Record::default());
            let runner = replay_runner(session, adapter, store, recorder.clone());
            let result = runner.run_turn("Follow up").await;
            let requests = server.requests();
            let input = requests[1].body["input"].to_string();
            assert!(input.contains("Changed task") && input.contains("Done."));
            assert!(!input.contains("private-proof"));
            assert!(recorder.0.lock().unwrap().is_empty());
            assert_eq!(requests.len(), 2);
            assert!(
                matches!(result, Err(AgentError::Provider(ProviderError::Http{
                status: actual, message, ..
            })) if actual == status && message != REPLAY_CODE)
            );
        }
    }

    #[tokio::test]
    async fn responses_repair_requires_unambiguous_rejection_and_never_repeats_a_tool() {
        let first = responses_turn(vec![json!({"type":"response.completed","response":{
            "status":"completed","output":[
                {"type":"reasoning","id":"rs_1","encrypted_content":"private-proof","summary":[]},
                {"type":"function_call","id":"fc_1","call_id":"call_1","name":"record","arguments":"{\"n\":7}","status":"completed"}
            ]
        }})]);
        let done = responses_turn(vec![json!({"type":"response.completed","response":{
            "status":"completed","output":[
                {"type":"message","id":"msg_1","content":[{"type":"output_text","text":"Done."}]}
            ]
        }})]);
        let error = json!({"code":REPLAY_CODE,"type":"invalid_request_error","param":"input","message":"private-proof"});
        let refusal = json!({"error":error}).to_string();
        let cases = [
            ("genuine", 400, refusal.clone(), None, true),
            ("rejected again", 422, refusal.clone(), None, true),
            (
                "zero",
                422,
                refusal.clone(),
                Some(("retry-after", "0")),
                true,
            ),
            (
                "veto",
                400,
                refusal.clone(),
                Some(("x-should-retry", "false")),
                false,
            ),
            (
                "delay",
                422,
                refusal.clone(),
                Some(("retry-after-ms", "25")),
                false,
            ),
            ("plain", 400, REPLAY_CODE.to_owned(), None, false),
            (
                "usage",
                400,
                json!({"error":error,"usage":{"output_tokens":1}}).to_string(),
                None,
                false,
            ),
            (
                "billed",
                422,
                json!({"error":{"code":REPLAY_CODE,"billing":{"charged":true}}}).to_string(),
                None,
                false,
            ),
            (
                "output",
                400,
                json!({"error":error,"output":["private-proof"]}).to_string(),
                None,
                false,
            ),
            (
                "truncated",
                400,
                format!("{refusal:2048}{}", json!({"usage":{"input_tokens":2}})),
                None,
                false,
            ),
        ];
        let mut failures = Vec::new();
        for (name, status, body, header, repair) in cases {
            let rejection = CassetteTurn {
                status,
                headers: header
                    .into_iter()
                    .map(|(k, v)| (k.into(), v.into()))
                    .collect(),
                sse_frames: vec![body],
            };
            let repeated = name == "rejected again";
            let final_turn = if repeated {
                CassetteTurn {
                    status,
                    headers: HashMap::new(),
                    sse_frames: vec![json!({"error":{"code":REPLAY_CODE}}).to_string()],
                }
            } else {
                done.clone()
            };
            let server = MockServer::start(vec![first.clone(), rejection, final_turn]).await;
            let adapter = Arc::new(
                provider(&format!("{}/v1/responses", server.base_url)).with_provider_id("lab"),
            );
            let session = Uuid::new_v4();
            let store = Arc::new(InMemoryMessageStore::new());
            let recorder = Arc::new(Record::default());
            let runner = replay_runner(session, adapter, store.clone(), recorder.clone());
            let result = runner.run_turn("Observe once").await;
            assert_eq!(*recorder.0.lock().unwrap(), vec![json!({"n":7})]);
            let requests = server.requests();
            assert!(requests[1].body["input"]
                .to_string()
                .contains("private-proof"));
            if requests.len() != 2 + usize::from(repair) || result.is_ok() != (repair && !repeated)
            {
                failures.push(name);
                continue;
            }
            if repair {
                let input = requests[2].body["input"].to_string();
                assert!(!input.contains("private-proof") && !input.contains("fc_1"));
                assert!(input.contains("call_1") && input.contains("observed"));
            }
            if !repair || repeated {
                assert!(
                    matches!(result, Err(AgentError::Provider(ProviderError::Http{
                    status: actual, message, ..
                })) if actual == status && !message.contains("private-proof") && message != REPLAY_CODE)
                );
            }
            let rows = store.load_messages(session).unwrap();
            assert!(rows
                .iter()
                .flat_map(|row| &row.parts)
                .any(|part| matches!(part,
                    MessagePart::ProviderReplay(record) if record.provider == "openai_responses"
                )));
        }
        assert!(
            failures.is_empty(),
            "unexpected replay repair in {failures:?}"
        );
    }

    async fn check(arguments: Value, extra: Option<Value>, finish: Value, expected: Option<Value>) {
        let continuation =
            extra.map(|tool_calls| json!({"choices":[{"delta":{"tool_calls":tool_calls}}]}));
        check_frame(arguments, continuation, finish, expected).await;
    }

    async fn check_frame(
        arguments: Value,
        extra: Option<Value>,
        finish: Value,
        expected: Option<Value>,
    ) {
        let start = json!({"choices":[{"delta":{"tool_calls":[{
            "index":0, "type":"function","id":"c","function":{"name":"record","arguments":arguments}
        }]}}]});
        let mut frames = vec![format!("data: {start}\n\n")];
        if let Some(continuation) = extra {
            frames.push(format!("data: {continuation}\n\n"));
        }
        let end = json!({"choices":[{"delta":{},"finish_reason":finish}]});
        let usage = json!({"choices":[],"usage":{"prompt_tokens":9,"completion_tokens":7}});
        frames.extend([
            format!("data: {end}\n\n"),
            format!("data: {usage}\n\n"),
            "data: [DONE]\n\n".into(),
        ]);
        let mut turns = vec![CassetteTurn {
            status: 200,
            headers: HashMap::from([("content-type".into(), "text/event-stream".into())]),
            sse_frames: frames,
        }];
        turns.extend(load_cassette("basic_text.jsonl"));
        let server = MockServer::start(turns).await;
        let adapter = provider(&server.base_url).with_provider_id("lab");
        let session = Uuid::new_v4();
        let store = Arc::new(InMemoryMessageStore::new());
        let recorder = Arc::new(Record::default());
        let model: ModelSpec = serde_json::from_value(json!({
            "id":"local","provider":"lab","context_window":100000,"max_output":1024
        }))
        .unwrap();
        let runner = AgentRunner::new(
            AgentRunnerConfig::new(session, Arc::new(adapter), model, "test", store.clone())
                .with_tools(vec![recorder.clone()])
                .with_max_steps_per_turn(2),
        );
        let result = runner.run_turn("record once").await;
        let valid = expected.is_some();
        assert_eq!(
            *recorder.0.lock().unwrap(),
            expected.into_iter().collect::<Vec<_>>()
        );
        if valid {
            assert!(result.is_ok());
        } else {
            assert!(matches!(
                result,
                Err(AgentError::Provider(ProviderError::Stream { .. }))
            ));
        }
        let requests = server.requests();
        assert_eq!(requests.len(), 1 + usize::from(valid));
        assert_eq!(requests[0].body["tools"][0]["function"]["name"], "record");
        let messages = store.load_messages(session).unwrap();
        assert!(!format!("{messages:?}").contains("private-marker"));
        assert!(messages.iter().flat_map(|m| &m.parts).any(|p| matches!(
            p,
            MessagePart::StepMeta {
                input_tokens: 9,
                output_tokens: 7,
                ..
            }
        )));
        assert!(messages.iter().flat_map(|m| &m.parts).any(|p| matches!(p,
            MessagePart::ToolResult {call_id,is_error,..} if call_id=="c" && *is_error!=valid)));
    }

    #[tokio::test]
    async fn chat_gateway_native_finish_cannot_be_overridden_by_a_delayed_normalized_marker() {
        for (native, valid) in [
            (json!("MAX_TOKENS"), false),
            (json!("SAFETY"), false),
            (json!("pause_turn"), false),
            (json!({"private-marker":true}), false),
            (json!("private-marker"), false),
            (json!("tool_use"), true),
            (json!("STOP"), true),
            (Value::Null, true),
        ] {
            let last = json!({"choices":[{"index":0, "native_finish_reason":native, "delta":{
                "tool_calls":[{"index":0,"function":{"arguments":"1}"}}]
            }}]});
            check_frame(
                json!("{\"n\":"),
                Some(last),
                json!("tool_calls"),
                valid.then(|| json!({"n":1})),
            )
            .await;
        }
    }

    #[tokio::test]
    async fn chat_gateway_corruption_cannot_authorize_a_staged_tool() {
        for bad in [
            json!(["private-marker"]),
            json!("private-marker"),
            json!(5),
            json!(true),
        ] {
            check_frame(json!("{\"n\":1}"), Some(bad), json!("tool_calls"), None).await;
        }
        for metadata in [Value::Null, json!({"future":"private-marker"})] {
            check_frame(
                json!("{\"n\":1}"),
                Some(metadata),
                json!("tool_calls"),
                Some(json!({"n":1})),
            )
            .await;
        }
    }

    #[tokio::test]
    async fn responses_native_interruption_prevents_dispatch_replay_and_automatic_continuation() {
        for (outer, nested, valid) in [
            (json!("MAX_TOKENS"), Value::Null, false),
            (Value::Null, json!("SAFETY"), false),
            (json!({"private":true}), Value::Null, false),
            (json!("STOP"), json!("tool_use"), false),
            (Value::Null, json!("MALFORMED_FUNCTION_CALL"), false),
            (json!("STOP"), json!("stop"), true),
            (Value::Null, json!("tool_use"), true),
        ] {
            for staged in [false, true] {
                let output = json!([
                    {"type":"reasoning","id":"rs_1","encrypted_content":"private-proof","summary":[]},
                    {"type":"function_call","id":"fc_1","call_id":"c","name":"record",
                        "arguments":"{\"n\":7}","status":"completed"}
                ]);
                let mut events = Vec::new();
                if staged {
                    events.push(json!({"type":"response.output_item.done","output_index":1,
                        "response_id":"resp_1","item":output[1]}));
                }
                events.push(
                    json!({"type":"response.completed","native_finish_reason":outer,
                    "response":{"id":"resp_1","status":"completed","output":output,
                        "finish_reason":"tool_calls","native_finish_reason":nested,
                        "usage":{"input_tokens":9,"output_tokens":7}}}),
                );
                let server = MockServer::start(vec![
                    responses_turn(events),
                    responses_turn(vec![json!({"type":"response.completed","response":{
                        "status":"completed","output":[{"type":"message","id":"msg_ok",
                            "content":[{"type":"output_text","text":"Recorded once."}]}]
                    }})]),
                ])
                .await;
                let adapter =
                    provider(&format!("{}/v1/responses", server.base_url)).with_provider_id("lab");
                let id = Uuid::new_v4();
                let store = Arc::new(InMemoryMessageStore::new());
                let recorder = Arc::new(Record::default());
                let runner = replay_runner(id, Arc::new(adapter), store.clone(), recorder.clone());
                let result = runner.run_turn("record once").await;
                let requests = server.requests();
                assert_eq!(requests.len(), 1 + usize::from(valid));
                let messages = store.load_messages(id).unwrap();
                assert!(!format!("{messages:?}").contains("private"));
                assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
                    part,
                    MessagePart::StepMeta {
                        input_tokens: 9,
                        output_tokens: 7,
                        ..
                    }
                )));
                if valid {
                    assert!(result.is_ok());
                    assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
                        part, MessagePart::Text{text} if text=="Recorded once."
                    )));
                    assert_eq!(*recorder.0.lock().unwrap(), [json!({"n":7})]);
                    assert!(requests[1].body["input"]
                        .to_string()
                        .contains("private-proof"));
                } else {
                    assert!(recorder.0.lock().unwrap().is_empty());
                    assert!(matches!(result,
                        Err(AgentError::Provider(ProviderError::Stream { message })) if !message.contains("private")
                    ));
                    assert!(!messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
                        part,
                        MessagePart::ToolCall { .. }
                            | MessagePart::ToolResult { .. }
                            | MessagePart::ProviderReplay(_)
                    )));
                }
            }
        }
    }

    #[tokio::test]
    async fn responses_namespace_cannot_dispatch_a_flat_tool_or_any_valid_siblings() {
        let first = json!({"type":"function_call","id":"fc_a","call_id":"a","name":"record",
            "arguments":"{\"n\":1}","status":"completed"});
        for namespace in [json!("private-group"), json!(""), json!(false), Value::Null] {
            let second = json!({"type":"function_call","id":"fc_b","call_id":"b","name":"record",
                "namespace":namespace,"arguments":"{\"n\":2}","status":"completed"});
            let terminal = json!({"type":"response.completed","response":{
                "id":"resp_1","status":"completed","output":[first,second],
                "usage":{"input_tokens":9,"output_tokens":7}
            }});
            let mut turns = vec![responses_turn(vec![terminal])];
            turns.push(responses_turn(vec![json!({"type":"response.completed",
                "response":{"status":"completed","output":[]}})]));
            let server = MockServer::start(turns).await;
            let adapter = provider(&format!("{}/v1/responses", server.base_url));
            let session = Uuid::new_v4();
            let store = Arc::new(InMemoryMessageStore::new());
            let recorder = Arc::new(Record::default());
            let model: ModelSpec = serde_json::from_value(json!({
                "id":"gpt-4.1","provider":"openai","context_window":100000,"max_output":1024
            }))
            .unwrap();
            let runner = AgentRunner::new(
                AgentRunnerConfig::new(session, Arc::new(adapter), model, "test", store.clone())
                    .with_tools(vec![recorder.clone()])
                    .with_max_steps_per_turn(2),
            );
            let result = runner.run_turn("record two values").await;
            let requests = server.requests();
            let tools = requests[0].body["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0]["type"], "function");
            assert_eq!(tools[0]["name"], "record");
            assert!(tools[0].get("namespace").is_none());
            let messages = store.load_messages(session).unwrap();
            assert!(messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
                part,
                MessagePart::StepMeta {
                    input_tokens: 9,
                    output_tokens: 7,
                    ..
                }
            )));
            if namespace.is_null() {
                assert!(result.is_ok());
                assert_eq!(requests.len(), 2);
                let values = recorder.0.lock().unwrap();
                assert_eq!(values.len(), 2);
                assert!(values.contains(&json!({"n":1})) && values.contains(&json!({"n":2})));
            } else {
                assert!(recorder.0.lock().unwrap().is_empty());
                assert_eq!(requests.len(), 1);
                assert!(matches!(result,
                    Err(AgentError::Provider(ProviderError::Stream { message })) if !message.contains("private")
                ));
                assert!(!format!("{messages:?}").contains("private"));
                assert!(!messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
                    part,
                    MessagePart::ToolCall { .. }
                        | MessagePart::ToolResult { .. }
                        | MessagePart::ProviderReplay(_)
                )));
            }
        }
    }

    #[tokio::test]
    async fn staged_calls_cannot_run_from_just_a_sentinel_or_an_ignored_continuation() {
        for reason in [Value::Null, json!(" "), json!("indeterminate")] {
            check(json!("{\"n\":2}"), None, reason, None).await;
        }
        for args in [json!(true), json!(41), json!([]), json!({"n":3})] {
            check(
                json!("{\"n\":2}"),
                Some(json!([{"index":0,"function":{"arguments":args}}])),
                json!("tool_calls"),
                None,
            )
            .await;
        }
        check(
            json!({"n":2}),
            Some(json!([{"index":0,"function":{"arguments":"{}"}}])),
            json!("stop"),
            None,
        )
        .await;
        check(
            json!("{\"n\":2}"),
            Some(json!({"extension":"private"})),
            json!("stop"),
            None,
        )
        .await;
    }

    #[tokio::test]
    async fn explicit_success_keeps_whole_objects_and_fragmented_json_exact() {
        check(
            json!({"n":2}),
            None,
            json!("tool_calls"),
            Some(json!({"n":2})),
        )
        .await;
        check(
            json!("{\"n\":"),
            Some(json!([{"index":0,"function":{"arguments":"7}"}}])),
            json!("stop"),
            Some(json!({"n":7})),
        )
        .await;
    }

    #[tokio::test]
    async fn data_only_responses_corruption_cannot_dispatch_or_retry_a_staged_call() {
        let call = json!({"type":"function_call","id":"fc","call_id":"c","name":"record",
            "arguments":"{\"n\":2}","status":"completed"});
        let usage = json!({"input_tokens":9,"output_tokens":7});
        let terminal = json!({"type":"response.completed","response":{
            "id":"resp_1","status":"completed","output":[call],"usage":usage
        }});
        for (frame, valid) in [
            (json!(["private"]), false),
            (
                json!({"type":null,"response":{"id":"resp_1","usage":usage}}),
                false,
            ),
            (
                json!({"type":"response.output_text.delta","delta":"private",
                "output_index":1,"content_index":"0"}),
                false,
            ),
            (
                json!({"type":"response.reasoning_summary_text.delta","delta":"private",
                "output_index":1,"summary_index":-1}),
                false,
            ),
            (Value::Null, true),
            (json!({"keepalive":true}), true),
            (json!({"type":"response.future_event"}), true),
        ] {
            let mut turn = responses_turn(vec![json!({
                "type":"response.output_item.done","output_index":0,"response_id":"resp_1","item":call
            })]);
            turn.sse_frames.extend([
                format!("data: {frame}\r\n\r\n"),
                format!("data: {terminal}\r\n\r\n"),
            ]);
            let server = MockServer::start(vec![
                turn,
                responses_turn(vec![json!({"type":"response.completed","response":{
                    "status":"completed","output":[]
                }})]),
            ])
            .await;
            let provider = provider(&format!("{}/responses", server.base_url));
            let session = Uuid::new_v4();
            let store = Arc::new(InMemoryMessageStore::new());
            let recorder = Arc::new(Record::default());
            let model: ModelSpec = serde_json::from_value(json!({
                "id":"gpt-4.1","provider":"openai","context_window":100000,"max_output":1024
            }))
            .unwrap();
            let runner = AgentRunner::new(
                AgentRunnerConfig::new(session, Arc::new(provider), model, "test", store.clone())
                    .with_tools(vec![recorder.clone()])
                    .with_max_steps_per_turn(2),
            );
            let result = runner.run_turn("record once").await;
            assert_eq!(recorder.0.lock().unwrap().len(), usize::from(valid));
            assert_eq!(server.requests().len(), 1 + usize::from(valid));
            if valid {
                assert!(result.is_ok());
            } else {
                assert!(matches!(result,
                    Err(AgentError::Provider(ProviderError::Stream { message })) if !message.contains("private")
                ));
            }
            let messages = store.load_messages(session).unwrap();
            assert!(!format!("{messages:?}").contains("private"));
            assert_eq!(
                messages.iter().flat_map(|m| &m.parts).any(|part| matches!(
                    part,
                    MessagePart::ToolCall { .. }
                        | MessagePart::ToolResult { .. }
                        | MessagePart::ProviderReplay(_)
                )),
                valid
            );
            let receipts = messages
                .iter()
                .flat_map(|m| &m.parts)
                .filter(|part| {
                    matches!(
                        part,
                        MessagePart::StepMeta {
                            input_tokens: 9,
                            output_tokens: 7,
                            ..
                        }
                    )
                })
                .count();
            assert_eq!(
                receipts,
                usize::from(valid || frame["response"]["usage"] == usage)
            );
        }
    }
}

#[tokio::test]
async fn structured_chat_retries_keep_schema_and_do_not_apply_it_to_later_turns() {
    let mut turns = load_cassette("retry_429_then_200.jsonl");
    turns.extend(load_cassette("basic_text.jsonl"));
    let server = MockServer::start(turns).await;
    let client = provider(&server.base_url);
    let schema = json!({"type":"object","properties":{"a":{"type":"string"}},"additionalProperties":false,"required":["a"]});
    let mut req = base_request();
    req.tools.push(ToolDefinition::new(
        "read",
        "inspect",
        json!({"type":"object"}),
    ));
    let items = client
        .stream_structured(req, false, std::sync::Arc::new(|_, _, _| {}), &schema)
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    assert!(!ok_chunks(&items).is_empty());
    assert!(!ok_chunks(&collect_chunks(&client, base_request()).await).is_empty());
    let recorded = server.requests();
    assert_eq!(recorded.len(), 3);
    for turn in &recorded[..2] {
        assert_eq!(
            turn.body["response_format"],
            json!({"type":"json_schema","json_schema":{"strict":true,"name":"answer","schema":schema}})
        );
        assert_eq!(turn.body["tools"][0]["function"]["name"], "read");
    }
    assert!(recorded[2].body.get("response_format").is_none());
}

#[tokio::test]
async fn structured_chat_does_not_echo_schemas_in_stream_failures() {
    let server = MockServer::start(vec![CassetteTurn {
        status: 200,
        headers: Default::default(),
        sse_frames: vec!["data: {\"error\":{\"message\":\"schema-private-name\"}}\n\n".into()],
    }])
    .await;
    let items = provider(&server.base_url)
        .stream_structured(
            base_request(),
            false,
            std::sync::Arc::new(|_, _, _| {}),
            &json!({"type":"object","title":"schema-private-name"}),
        )
        .await
        .unwrap()
        .collect::<Vec<_>>()
        .await;
    let error = items.iter().find_map(|i| i.as_ref().err()).unwrap();
    assert!(!format!("{error:?}").contains("schema-private-name"));
}

#[tokio::test]
async fn changed_model_chat_reserves_short_ids_and_matches_reversed_parallel_results_on_a_gateway()
{
    let server = MockServer::from_cassette("basic_text.jsonl").await;
    let provider = provider(&format!("{}/v1/", server.base_url));
    let long = format!("foreign_{}", "q".repeat(49));
    let reserved = "call_9095b60b28ca460e22b0bd42cc8c936b";
    let short = "call_7dc1c0b7d160f88dbd7dddee3d7a007b";
    let limit = "i".repeat(40);
    let mut req = base_request();
    let ids = [long.as_str(), reserved, limit.as_str()];
    let mut parts = ids
        .iter()
        .map(|id| MessagePart::tool_call(*id, "read", json!({"path":id})))
        .collect::<Vec<_>>();
    parts.push(MessagePart::step_meta("other", 5, 2, 0, 0, 0.0));
    req.messages
        .push(Message::new(Uuid::nil(), Role::Assistant, parts, 1001));
    for id in ids.iter().rev() {
        req.messages.push(Message::new(
            Uuid::nil(),
            Role::Tool,
            vec![MessagePart::tool_result(*id, "read", *id, false, false)],
            1002,
        ));
    }
    let replies = collect_chunks(&provider, req).await;
    assert!(matches!(
        ok_chunks(&replies).last(),
        Some(StreamChunk::Done { .. })
    ));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let rows = requests[0].body["messages"].as_array().unwrap();
    let start = rows
        .iter()
        .position(|row| row["role"] == "assistant")
        .unwrap();
    for (i, expected) in [short, reserved, limit.as_str()].iter().enumerate() {
        let call = &rows[start]["tool_calls"][i];
        let result = &rows[start + 3 - i];
        assert_eq!(call["id"], *expected);
        assert_eq!(result["tool_call_id"], *expected);
        let args: Value =
            serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(args["path"], ids[i]);
        assert_eq!(result["content"], ids[i]);
    }
}

#[tokio::test]
async fn pdf_preflight_omits_incomplete_file_before_serializing_chat_completions() {
    let server = MockServer::from_cassette("basic_text.jsonl").await;
    let provider = provider(&format!("{}/v1", server.base_url)).with_pdf_preflight();
    let mut request = base_request();
    let data = opencode_core::encode_base64(b"%PDF-1.4\nprivate bytes");
    request.messages[0].parts.push(MessagePart::document(
        "application/pdf",
        &data,
        Some("sensitive.pdf".into()),
    ));
    let results = collect_chunks(&provider, request).await;
    assert!(!results.is_empty() && results.iter().all(Result::is_ok));
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].body["messages"].to_string();
    assert!(body.contains("Say hello."));
    assert!(body.contains("PDF omitted:"));
    assert!(!body.contains(&data) && !body.contains("sensitive.pdf"));
}

#[tokio::test]
async fn provider_api_protocol_is_independent_of_the_custom_path_suffix() {
    use opencode_core::model::ProviderApi;
    let mut turns = load_cassette("basic_text.jsonl");
    turns.truncate(1);
    turns.push(responses_turn(vec![json!({
        "type":"response.completed","response":{"id":"resp_gateway","status":"completed","output":[
            {"type":"message","role":"assistant","content":[{"type":"output_text","text":"Gateway response."}]}
        ]}
    })]));
    let server = MockServer::start(turns).await;
    for api in [
        ProviderApi::ChatCompletions("/custom/responses".into()),
        ProviderApi::Responses("tenant/chat/completions".into()),
    ] {
        let client = provider(&format!("{}/base/", server.base_url))
            .with_provider_id("relay")
            .with_api_override(Some(&api))
            .with_model_aliases(
                &[("relay/test".to_owned(), "test".to_owned())]
                    .into_iter()
                    .collect(),
            );
        let mut req = base_request();
        req.model_id = "relay/test".to_owned();
        let chunks = collect_chunks(&client, req).await;
        assert!(matches!(
            ok_chunks(&chunks).last(),
            Some(StreamChunk::Done { .. })
        ));
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].path, "/base/custom/responses");
    assert_eq!(requests[1].path, "/base/tenant/chat/completions");
    assert!(requests[0].body["messages"].is_array() && requests[0].body.get("input").is_none());
    assert!(requests[1].body["input"].is_array() && requests[1].body.get("messages").is_none());
    assert!(requests
        .iter()
        .all(|r| r.body["model"] == "test" && r.body.get("service_tier").is_none()));
}

#[tokio::test]
async fn provider_api_bad_override_and_fast_mode_fail_before_transport() {
    use opencode_core::model::ProviderApi;
    let server = MockServer::from_cassette("basic_text.jsonl").await;
    for api in [
        ProviderApi::ChatCompletions("//example.test".into()),
        ProviderApi::Responses("../alternate".into()),
        ProviderApi::Messages("/wrong".into()),
    ] {
        let client = provider(&server.base_url).with_api_override(Some(&api));
        assert!(matches!(
            client.stream(base_request()).await,
            Err(ProviderError::Unsupported { .. })
        ));
    }
    let custom = ProviderApi::Responses("tenant/infer".into());
    let client = provider("https://api.openai.com/v1/responses")
        .with_provider_id("openai")
        .with_api_override(Some(&custom));
    assert!(!client.uses_direct_pricing("openai"));
    assert!(!client.supports_fast_mode("gpt-6.1-terra"));
    assert!(client.native_compactor("gpt-6.1-terra").is_none());
    assert!(server.requests().is_empty());
}
