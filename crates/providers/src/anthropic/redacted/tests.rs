use super::*;
use crate::anthropic::{scoped_stream, AnthropicProvider, INTERLEAVED_THINKING_BETA};
use eventsource_stream::Event;
use futures::StreamExt;
use opencode_core::provider::{PromptCacheBreakpoint, ProviderError};
use serde_json::json;

const SECRET: &str = "  REDACTED-OPAQUE-1+/==  ";
const SIGNATURE: &str = "PRIVATE-SIGNATURE";
const BASE: &str = "https://api.anthropic.com";
const KEY: &str = "test-only-credential";
const MODEL: &str = "claude-sonnet-5-5";

fn prefix_rejection(position: &str) -> String {
    json!({"type":"error","error":{"type":"invalid_request_error","message":
        format!("{position}: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\".")}}).to_string()
}

struct Attempt {
    beta: Option<String>,
    body: Value,
}

async fn binding_attempts(
    provider: AnthropicProvider,
    req: &CompletionRequest,
    fast: bool,
    replies: &[(u16, &str, &str)],
) -> (Result<(), ProviderError>, Vec<Attempt>) {
    binding_attempts_with_missing_bytes(provider, req, fast, replies, 0).await
}

async fn binding_attempts_with_missing_bytes(
    mut provider: AnthropicProvider,
    req: &CompletionRequest,
    fast: bool,
    replies: &[(u16, &str, &str)],
    missing: usize,
) -> (Result<(), ProviderError>, Vec<Attempt>) {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    provider.client = Ok(reqwest::Client::builder().no_proxy().build().unwrap());
    provider.retry.base_delay = std::time::Duration::ZERO;
    let (mut prepared, _) = provider.prepare(req, fast).unwrap();
    prepared.url = url;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let observe: opencode_core::provider::RetryObserver =
        std::sync::Arc::new(move |n, d, status| tx.send((n, d, status)).unwrap());
    let mut attempts = Vec::new();
    let pending = provider.send_with_retry(&mut prepared, Some(&observe));
    // Accept can win while reqwest is still establishing the connection.
    // Keep polling both sides through the body and response writes. Waiting
    // on the socket outside select could strand the client and its timeout.
    let result = {
        let server = async {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (status, headers, response) = replies[attempts.len()];
                let mut bytes = [0; 16 * 1024];
                let mut used = 0;
                let end = loop {
                    let n = stream.read(&mut bytes[used..]).await.unwrap();
                    assert_ne!(n, 0);
                    used += n;
                    if let Some(i) = bytes[..used].windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = std::str::from_utf8(&bytes[..end])
                    .unwrap()
                    .to_ascii_lowercase();
                assert!(head.starts_with("post /v1/messages "));
                let size: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                stream
                    .read_exact(&mut bytes[used..end + size])
                    .await
                    .unwrap();
                let beta = head
                    .lines()
                    .filter_map(|line| line.strip_prefix("anthropic-beta: "))
                    .collect::<Vec<_>>();
                assert!(beta.len() <= 1);
                attempts.push(Attempt {
                    beta: beta.first().map(|v| v.to_string()),
                    body: serde_json::from_slice(&bytes[end..end + size]).unwrap(),
                });
                let length = response.len() + missing;
                stream.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n{headers}\r\n{response}").as_bytes()).await.unwrap();
            }
        };
        tokio::select! {
            done = pending => done.map(|_| ()),
            _ = server => unreachable!("loopback server returned unexpectedly"),
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("prefix retry stalled"),
        }
    };
    for (i, &(status, _, _)) in replies
        .iter()
        .take(attempts.len().saturating_sub(1))
        .enumerate()
    {
        assert_eq!(
            rx.try_recv().unwrap(),
            (i as u32 + 1, std::time::Duration::ZERO, Some(status))
        );
    }
    assert!(rx.try_recv().is_err());
    (result, attempts)
}

#[tokio::test]
async fn prefix_repair_keeps_authenticated_history_titles_cache_and_fast_mode() {
    let mut req = history("claude-opus-5-6").await;
    req.reasoning_effort = Some(opencode_core::provider::ReasoningEffort::High);
    let original = serde_json::to_vec(&req).unwrap();
    let native = client("anthropic", BASE, KEY).with_thinking_titles(true);
    let rejected = prefix_rejection("messages.1.content.0");
    let (result, attempts) =
        binding_attempts(native, &req, true, &[(400, "", &rejected), (200, "", "")]).await;
    result.unwrap();
    assert_eq!(attempts.len(), 2);
    let mut first = attempts[0].body.clone();
    assert_eq!(
        attempts[0].beta.as_deref(),
        Some("thinking-display-titles-2026-12-01")
    );
    assert_eq!(first["speed"], "fast");
    assert_eq!(
        first["thinking"],
        json!({"type":"adaptive","display":"titles"})
    );
    assert_eq!(first["messages"][1]["content"][0]["data"], SECRET);
    assert_eq!(first["messages"][1]["content"][1]["signature"], SIGNATURE);
    first["thinking"]["block_binding"] = json!({"prefix_mismatch_behavior":"drop_block"});
    assert_eq!(
        attempts[1].beta.as_deref(),
        Some("thinking-binding-controls-2026-08-01,thinking-display-titles-2026-12-01")
    );
    assert_eq!(attempts[1].body, first);
    assert_eq!(serde_json::to_vec(&req).unwrap(), original);
}

fn client(provider: &str, url: &str, key: &str) -> AnthropicProvider {
    AnthropicProvider::new(AnthropicConfig {
        api_key: key.into(),
        base_url: url.into(),
    })
    .with_provider_id(provider)
}

fn signed_request(model: &str) -> CompletionRequest {
    let mut req = request(model);
    let session = req.messages[0].session_id;
    req.messages.push(Message::new(
        session,
        Role::Assistant,
        vec![
            MessagePart::reasoning("plan", Some(SIGNATURE.into())),
            MessagePart::text("ready"),
        ],
        2,
    ));
    req.messages
        .push(Message::text(session, Role::User, "go", 3));
    req.reasoning_effort = Some(opencode_core::provider::ReasoningEffort::Medium);
    req
}

#[tokio::test]
async fn signed_prefix_repair_once_shares_retry_budget_and_never_echoes_signatures() {
    let req = signed_request(MODEL);
    let mut rejection: Value =
        serde_json::from_str(&prefix_rejection("messages.1.content.0")).unwrap();
    rejection["error"]["message"] =
        format!("Updated guidance. The block is bound to a different conversation. {SIGNATURE}")
            .into();
    let rejected = rejection.to_string();
    let mismatch = (400, "", rejected.as_str());
    let busy = (503, "", "");
    let (err, attempts) = binding_attempts(
        client("anthropic", BASE, KEY),
        &req,
        false,
        &[busy, mismatch, mismatch],
    )
    .await;
    assert_eq!(attempts.len(), 3);
    assert_eq!(attempts[0].body, attempts[1].body);
    assert!(attempts[0].beta.is_none() && attempts[1].beta.is_none());
    assert_eq!(
        attempts[2].beta.as_deref(),
        Some("thinking-binding-controls-2026-08-01")
    );
    assert_eq!(
        attempts[2].body["thinking"],
        json!({"type":"adaptive","display":"summarized","block_binding":{"prefix_mismatch_behavior":"drop_block"}})
    );
    let err = err.unwrap_err();
    assert!(matches!(err, ProviderError::Http { status: 400, .. }));
    assert!(!format!("{err:?}").contains(SIGNATURE));
    for (limit, replies) in [
        (0, vec![mismatch]),
        (1, vec![busy, mismatch]),
        (1, vec![mismatch, busy]),
        (
            3,
            vec![(
                400,
                "X-Should-Retry: true\r\nX-Should-Retry: FaLsE\r\n",
                rejected.as_str(),
            )],
        ),
        (3, vec![(400, "Retry-After: 900\r\n", rejected.as_str())]),
        (3, vec![(422, "", rejected.as_str())]),
    ] {
        let mut provider = client("anthropic", BASE, KEY);
        provider.retry.max_retries = limit;
        let (err, attempts) = binding_attempts(provider, &req, false, &replies).await;
        assert_eq!(attempts.len(), replies.len());
        let err = err.unwrap_err();
        assert_eq!(err.status(), Some(replies.last().unwrap().0));
        assert!(!format!("{err:?}").contains(SIGNATURE));
    }
}

#[test]
fn prefix_recovery_requires_native_adaptive_replay_and_a_matching_wire_position() {
    use crate::anthropic::binding::recover;
    let native = client("anthropic", BASE, KEY);
    let req = signed_request(MODEL);
    let rejection = prefix_rejection("messages.1.content.0");
    let refuse = |provider: &AnthropicProvider, req: &CompletionRequest, excerpt: &str| {
        let (mut wire, _) = provider.prepare(req, false).unwrap();
        let initial = wire.encode().unwrap();
        let beta = wire.beta_header;
        assert!(!recover(provider, &mut wire, excerpt));
        assert_eq!(wire.encode().unwrap(), initial);
        assert_eq!(wire.beta_header, beta);
    };
    for provider in [
        client("relay", BASE, KEY),
        client("anthropic", "https://api.anthropic.com/v1", KEY),
        client("anthropic", "https://api.anthropic.com.example", KEY),
        client("anthropic", BASE, "public"),
        client("anthropic", BASE, ""),
    ] {
        refuse(&provider, &req, &rejection);
    }
    for model in [
        "claude-sonnet-4-5",
        "claude-opus-4-8",
        "claude-opus-5",
        "claude-fable-5",
        "claude-sonnet-5-5-alias",
    ] {
        refuse(&native, &signed_request(model), &rejection);
    }
    let mut no_explicit_effort = req.clone();
    no_explicit_effort.reasoning_effort = None;
    refuse(&native, &no_explicit_effort, &rejection);
    let mut unsigned = req.clone();
    unsigned.messages[1].parts[0] = MessagePart::reasoning("plan", Some(" ".into()));
    refuse(&native, &unsigned, &rejection);
    let bare = json!({"type":"error","error":{"type":"invalid_request_error","message":"The block is bound to a different conversation."}});
    refuse(&native, &unsigned, &bare.to_string());
    for path in [
        "messages.0.content.0",
        "messages.1.content.1",
        "messages.1.content.99",
        "messages.+1.content.0",
        "messages.1.content.00",
        "messages.1.content.0.extra",
        "messages.18446744073709551616.content.0",
    ] {
        refuse(&native, &req, &prefix_rejection(path));
    }
    for (field, value) in [
        ("/type", json!("message")),
        ("/error/type", json!("authentication_error")),
        (
            "/error/message",
            json!("Invalid signature in thinking block."),
        ),
        (
            "/error/message",
            json!("Do not retry: The block is bound to a different conversation."),
        ),
        (
            "/error/message",
            json!("The block is bound to a different conversation id."),
        ),
        ("/error/message", Value::Null),
    ] {
        let mut changed = bare.clone();
        *changed.pointer_mut(field).unwrap() = value;
        refuse(&native, &req, &changed.to_string());
    }
    let mut conflict = bare.clone();
    conflict["error"]["details"] = json!({"error_code":"unrelated"});
    refuse(&native, &req, &conflict.to_string());
    refuse(&native, &req, &format!("{rejection}{}", " ".repeat(2048)));
    refuse(&native, &req, &format!("{rejection}{rejection}"));
    refuse(
        &native,
        &req,
        &rejection.replace(
            "\"type\":\"error\"",
            "\"type\":\"error\",\"type\":\"error\"",
        ),
    );
    for model in [
        "claude-fable-5-1",
        "claude-fable-5-2",
        "claude-mythos-5-1",
        "claude-mythos-5-2",
        "claude-opus-5-5",
        "claude-opus-5-6",
        "claude-sonnet-5-5",
        "claude-sonnet-5-6",
        "claude-haiku-5-5",
    ] {
        let (mut wire, _) = native.prepare(&signed_request(model), false).unwrap();
        assert!(recover(&native, &mut wire, &rejection), "{model}");
        assert!(!recover(&native, &mut wire, &rejection));
    }
}

#[tokio::test]
async fn prefix_repair_requires_a_complete_unbilled_rejection() {
    let req = signed_request(MODEL);
    let mut rejection: Value =
        serde_json::from_str(&prefix_rejection("messages.1.content.0")).unwrap();
    rejection["request_id"] = json!("req_1");
    rejection["error"]["details"] = json!({"error_code":null});
    let ordinary = rejection.to_string();
    let replies = [
        (400, "Retry-After: 0\r\n", ordinary.as_str()),
        (200, "", ""),
    ];
    let (result, attempts) =
        binding_attempts(client("anthropic", BASE, KEY), &req, false, &replies).await;
    result.unwrap();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[1].beta.is_some());
    // Complete JSON does not imply a complete body. The socket closed
    // before all the bytes the provider announced were received.
    let (result, attempts) = binding_attempts_with_missing_bytes(
        client("anthropic", BASE, KEY),
        &req,
        false,
        &replies,
        1,
    )
    .await;
    assert_eq!(attempts.len(), 1);
    assert_eq!(result.unwrap_err().status(), Some(400));

    let mut unexpected = Vec::new();
    for position in ["", "/error", "/error/details"] {
        for extra in ["usage", "output", "cost", "billing", "response"] {
            let mut ambiguous = rejection.clone();
            ambiguous.pointer_mut(position).unwrap()[extra] = json!({"value":"PRIVATE-MARKER"});
            let body = ambiguous.to_string();
            let (result, attempts) = binding_attempts(
                client("anthropic", BASE, KEY),
                &req,
                false,
                &[(400, "X-Should-Retry: true\r\n", &body), (200, "", "")],
            )
            .await;
            if attempts.len() != 1 || result.is_ok() {
                unexpected.push((position, extra));
                continue;
            }
            assert!(attempts[0].beta.is_none());
            let error = result.unwrap_err();
            assert_eq!(error.status(), Some(400));
            assert!(!format!("{error:?}").contains("PRIVATE"));
        }
    }
    assert!(
        unexpected.is_empty(),
        "ambiguous replay repair for {unexpected:?}"
    );
}

fn request(model: &str) -> CompletionRequest {
    let mut user = Message::text(Uuid::from_u128(10), Role::User, "check the source", 1);
    user.id = Uuid::from_u128(11);
    CompletionRequest {
        model_id: model.into(),
        system_prompt: "local fixture".into(),
        messages: vec![user],
        tools: vec![],
        max_tokens: 8192,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: vec![],
    }
}

fn event(kind: &str, data: Value) -> Event {
    Event {
        event: kind.into(),
        data: data.to_string(),
        ..Default::default()
    }
}

fn start(index: usize, block: Value) -> Event {
    event(
        "content_block_start",
        json!({"index":index,"content_block":block}),
    )
}

fn end(index: usize) -> Event {
    event("content_block_stop", json!({"index":index}))
}

fn hidden(index: usize, value: &str) -> [Event; 2] {
    [
        start(index, json!({"type":"redacted_thinking","data":value})),
        end(index),
    ]
}

fn stop(reason: &str) -> [Event; 2] {
    [
        event(
            "message_delta",
            json!({"delta":{"stop_reason":reason},"usage":{"output_tokens":12}}),
        ),
        event("message_stop", json!({})),
    ]
}

async fn decode(
    provider: &AnthropicProvider,
    request: &CompletionRequest,
    frames: Vec<Event>,
) -> Vec<Result<StreamChunk, ProviderError>> {
    let (prepared, report) = provider.prepare(request, false).unwrap();
    let capture = prepared
        .scope
        .as_ref()
        .and_then(|scope| Capture::new(scope, request.messages.last()?));
    let events = futures::stream::iter(frames.into_iter().map(Ok));
    scoped_stream(
        Box::pin(events),
        KEY,
        report,
        capture,
        prepared.private,
        provider.is_direct(),
    )
    .collect()
    .await
}

#[tokio::test]
async fn iteration_usage_sums_compaction_and_fallback_receipts_once() {
    let native = client("anthropic", BASE, KEY);
    let req = request(MODEL);
    for (receipt, expected) in [
        (
            json!({"input_tokens":23000, "output_tokens":1000, "iterations":[
                {"type":"compaction","input_tokens":180000,"output_tokens":3500},
                {"type":"message","input_tokens":23000,"output_tokens":1000}
            ]}),
            (203000, 4500, 0, 0),
        ),
        (
            json!({"input_tokens":0,"output_tokens":0,"iterations":[
                {"type":"compaction","input_tokens":7,"cache_read_input_tokens":3,"output_tokens":2}
            ]}),
            (7, 2, 3, 0),
        ),
        (
            json!({"input_tokens":150,"output_tokens":220,"cache_read_input_tokens":180000,"cache_creation_input_tokens":500,"iterations":[
                {"type":"message","input_tokens":100,"cache_read_input_tokens":90000,"cache_creation_input_tokens":500,"output_tokens":20},
                {"type":"fallback_message","input_tokens":50,"cache_read_input_tokens":90000,"cache_creation_input_tokens":0,"output_tokens":200}
            ]}),
            (150, 220, 180000, 500),
        ),
        (
            json!({"input_tokens":11, "output_tokens":20,"cache_read_input_tokens":55,"iterations":[
                {"type":"compaction","input_tokens":7,"cache_creation_input_tokens":2,"cache_read_input_tokens":null},
                {"type":"message","output_tokens":3}
            ]}),
            (7, 3, 55, 2),
        ),
        (
            json!({"input_tokens":2,"output_tokens":3,"iterations":[]}),
            (2, 3, 0, 0),
        ),
        (
            json!({"input_tokens":3,"output_tokens":4,"iterations":null}),
            (3, 4, 0, 0),
        ),
        (json!({"iterations":[{"type":"message"}]}), (0, 0, 0, 0)),
    ] {
        let chunks = decode(
            &native,
            &req,
            vec![
                event("message_start", json!({"message":{"usage":receipt}})),
                event(
                    "message_delta",
                    json!({"delta":{"stop_reason":"end_turn"},"usage":receipt}),
                ),
                event("message_stop", json!({"usage":receipt})),
            ],
        )
        .await;
        assert!(
            matches!(chunks.as_slice(), [Ok(StreamChunk::Usage(u)), Ok(StreamChunk::Done {..})]
            if (u.input_tokens,u.output_tokens,u.cache_read_tokens,u.cache_write_tokens)==expected),
            "{chunks:?} expected {expected:?}"
        );
    }
}

#[tokio::test]
async fn iteration_usage_bounds_rows_saturates_counters_and_rejects_invalid_receipts() {
    use crate::anthropic::iterations::MAX_ITERATIONS;
    let native = client("anthropic", BASE, KEY);
    let req = request(MODEL);
    let receipt = |rows: Value| {
        event(
            "message_start",
            json!({"message":{"usage":{"iterations":rows}}}),
        )
    };
    let max = json!({"input_tokens":u32::MAX,"output_tokens":u32::MAX,"cache_read_input_tokens":u32::MAX,"cache_creation_input_tokens":u32::MAX});
    let chunks = decode(
        &native,
        &req,
        vec![
            receipt(json!([max, max])),
            event("message_stop", json!({"stop_reason":"end_turn"})),
        ],
    )
    .await;
    assert!(
        matches!(chunks.as_slice(), [Ok(StreamChunk::Usage(u)), Ok(StreamChunk::Done {..})]
        if [u.input_tokens,u.output_tokens,u.cache_read_tokens,u.cache_write_tokens] == [u32::MAX;4])
    );
    let mut rows = vec![json!({"input_tokens":1}); MAX_ITERATIONS];
    let chunks = decode(
        &native,
        &req,
        vec![
            receipt(json!(rows)),
            event("message_stop", json!({"stop_reason":"end_turn"})),
        ],
    )
    .await;
    assert!(
        matches!(chunks.as_slice(), [Ok(StreamChunk::Usage(u)), Ok(StreamChunk::Done {..})]
        if u.input_tokens as usize == MAX_ITERATIONS)
    );
    rows.push(json!({}));
    for invalid in [
        Value::Array(rows),
        json!([[1, 2, 3, 4]]),
        json!({}),
        json!([null]),
        json!([{"input_tokens":-1}]),
        json!([{"output_tokens":SECRET}]),
        json!([{"cache_read_input_tokens":1.5}]),
    ] {
        let chunks = decode(
            &native,
            &req,
            vec![
                receipt(invalid),
                start(
                    0,
                    json!({"type":"tool_use","id":"never","name":"write","input":{}}),
                ),
                end(0),
                event("message_stop", json!({"stop_reason":"tool_use"})),
            ],
        )
        .await;
        assert!(matches!(
            chunks.as_slice(),
            [Err(ProviderError::Decode { .. })]
        ));
        assert!(!format!("{chunks:?}").contains(SECRET));
    }
}

#[tokio::test]
async fn iteration_error_receipts_keep_private_speed_and_sparse_usage() {
    use opencode_core::provider::ServiceTier;
    let native = client("anthropic", BASE, KEY);
    let req = signed_request("claude-opus-5-6");
    let chunks = decode(&native,&req,vec![
        event("message_start",json!({"message":{"usage":{"input_tokens":3,"cache_creation_input_tokens":11,"speed":"fast"}}})),
        event("message_delta",json!({"usage":{"iterations":[{"input_tokens":8,"output_tokens":1},{"input_tokens":2}]}})),
        event("error",json!({"error":{"message":SECRET},"usage":{"cache_read_input_tokens":4,"output_tokens":999,"iterations":[
            {"type":"compaction","output_tokens":2},
            {"type":"message","output_tokens":7}
        ]}})),
    ]).await;
    assert!(
        matches!(chunks.as_slice(),[
        Ok(StreamChunk::ServiceTier(ServiceTier::Fast)),
        Ok(StreamChunk::Usage(u)),
        Err(ProviderError::Stream{..}),
    ] if (u.input_tokens,u.output_tokens,u.cache_read_tokens,u.cache_write_tokens)==(10,9,4,11)),
        "{chunks:?}"
    );
    assert!(!format!("{chunks:?}").contains(SECRET));
}

async fn history(model: &str) -> CompletionRequest {
    let mut frames = Vec::from(hidden(0, SECRET));
    frames.push(start(
        1,
        json!({"type":"thinking","thinking":"plan","signature":SIGNATURE}),
    ));
    frames.push(end(1));
    frames.extend(hidden(2, "redacted-B"));
    frames.push(start(3, json!({"type":"thinking","signature":"sig-B"})));
    frames.push(end(3));
    frames.push(start(4, json!({"type":"text","text":"α"})));
    frames.push(end(4));
    frames.extend(hidden(5, "redacted-C"));
    frames.extend(hidden(6, "redacted-D"));
    frames.push(start(7, json!({"type":"text","text":"β"})));
    frames.push(end(7));
    frames.push(start(
        8,
        json!({"type":"tool_use","name":"read","id":"call-a","input":{}}),
    ));
    for part in [r#"{"z":2,"#, r#""a":1}"#] {
        frames.push(event(
            "content_block_delta",
            json!({
                "index":8,"delta":{"type":"input_json_delta","partial_json":part}
            }),
        ));
    }
    frames.push(end(8));
    frames.extend(hidden(9, "redacted-E"));
    frames.push(start(
        10,
        json!({"type":"tool_use","name":"list","id":"call-b","input":{}}),
    ));
    frames.push(end(10));
    frames.extend(hidden(11, "redacted-F"));
    frames.extend(stop("tool_use"));
    let mut req = request(model);
    let provider = client("anthropic", BASE, KEY);
    let chunks = decode(&provider, &req, frames)
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(!format!("{chunks:?}").contains(SECRET));
    let mut private = None;
    let mut visible = Vec::new();
    for chunk in chunks {
        if let StreamChunk::ProviderReplay(data) = chunk {
            assert!(private.replace(data).is_none());
        } else {
            visible.push(chunk);
        }
    }
    assert!(matches!(visible.as_slice(), [
        StreamChunk::ReasoningDelta(text), StreamChunk::ReasoningSignature(_),
        StreamChunk::ReasoningBoundary, StreamChunk::ReasoningSignature(_),
        StreamChunk::TextDelta(a), StreamChunk::TextDelta(b),
        StreamChunk::ToolCallStart {..}, StreamChunk::ToolCallArgsDelta {..},
        StreamChunk::ToolCallArgsDelta {..}, StreamChunk::ToolCallStart {..},
        StreamChunk::Usage(_), StreamChunk::Done { .. }
    ] if text=="plan" && a=="α" && b=="β"));
    let replay = private.unwrap();
    let raw = serde_json::to_string(&replay).unwrap();
    for marker in [
        KEY,
        SIGNATURE,
        BASE,
        model,
        "call-a",
        "check the source",
        "plan",
    ] {
        assert!(!raw.contains(marker));
    }
    let session = req.messages[0].session_id;
    let mut assistant = Message::new(
        session,
        Role::Assistant,
        vec![
            MessagePart::reasoning("plan", Some(SIGNATURE.into())),
            MessagePart::reasoning("", Some("sig-B".into())),
            MessagePart::text("αβ"),
            MessagePart::tool_call("call-a", "read", json!({"a":1,"z":2})),
            MessagePart::tool_call("call-b", "list", Value::Null),
            MessagePart::ProviderReplay(replay),
            MessagePart::step_meta(model, 20, 12, 0, 0, 0.0),
        ],
        2,
    );
    assistant.id = Uuid::from_u128(12);
    let public = serde_json::to_string(&assistant.public_parts().collect::<Vec<_>>()).unwrap();
    assert!(!public.contains(SECRET) && !public.contains("provider_replay"));
    req.prompt_cache_breakpoints
        .push(PromptCacheBreakpoint::Message {
            message_id: assistant.id,
            part_index: 2,
        });
    req.messages.push(assistant);
    req.messages.push(Message::new(
        session,
        Role::Tool,
        vec![
            MessagePart::tool_result("call-a", "read", "source", false, false),
            MessagePart::tool_result("call-b", "list", "paths", false, false),
        ],
        3,
    ));
    serde_json::from_slice(&serde_json::to_vec(&req).unwrap()).unwrap()
}

#[tokio::test]
async fn opaque_blocks_round_trip_in_native_order_with_signatures_text_tools_and_cache() {
    for model in [MODEL, "claude-sonnet-4-5"] {
        let req = history(model).await;
        let provider = client("anthropic", "https://api.anthropic.com/", KEY);
        let (prepared, _) = provider.prepare(&req, false).unwrap();
        assert!(prepared.private);
        assert_eq!(
            prepared.beta_header,
            (model != MODEL).then_some(INTERLEAVED_THINKING_BETA)
        );
        assert!(!format!("{prepared:?}").contains(SECRET));
        let body = serde_json::to_value(prepared.body).unwrap();
        assert_eq!(
            body["messages"][1]["content"],
            json!([
                {"type":"redacted_thinking","data":SECRET},
                {"type":"thinking","thinking":"plan","signature":SIGNATURE},
                {"type":"redacted_thinking","data":"redacted-B"},
                {"type":"thinking","thinking":"","signature":"sig-B"},
                {"type":"text","text":"α"},
                {"type":"redacted_thinking","data":"redacted-C"},
                {"type":"redacted_thinking","data":"redacted-D"},
                {"type":"text","text":"β","cache_control":{"type":"ephemeral"}},
                {"type":"tool_use","id":"call-a","name":"read","input":{"a":1,"z":2}},
                {"type":"redacted_thinking","data":"redacted-E"},
                {"type":"tool_use","id":"call-b","name":"list","input":{}},
                {"type":"redacted_thinking","data":"redacted-F"}
            ])
        );
        assert!(!body.to_string().contains("provider_replay"));
    }
}

fn assert_ordinary(provider: &AnthropicProvider, req: &CompletionRequest) {
    let (prepared, _) = provider.prepare(req, false).unwrap();
    assert!(!prepared.private);
    let wire = serde_json::to_string(&prepared.body).unwrap();
    for secret in [
        SECRET,
        SIGNATURE,
        "redacted_thinking",
        "redacted-C",
        "provider_replay",
    ] {
        assert!(!wire.contains(secret));
    }
    assert!(wire.contains("call-a") && wire.contains("call-b"));
}

#[tokio::test]
async fn mismatched_credentials_origins_providers_and_transcripts_drop_the_entire_record() {
    let req = history(MODEL).await;
    let native = client("anthropic", BASE, KEY);
    // A rotated credential may capture new blocks on the official route,
    // but neither key may replay the other key's record.
    let rotated = client("anthropic", BASE, "different-credential");
    assert_ordinary(&rotated, &req);
    let mut next = request(MODEL);
    let mut frames = Vec::from(hidden(0, SECRET));
    frames.extend(stop("end_turn"));
    let chunks = decode(&rotated, &next, frames).await;
    let Ok(StreamChunk::ProviderReplay(replay)) = &chunks[0] else {
        panic!("no new replay")
    };
    next.messages.push(Message::new(
        next.messages[0].session_id,
        Role::Assistant,
        vec![MessagePart::ProviderReplay(replay.clone())],
        2,
    ));
    assert!(rotated.prepare(&next, false).unwrap().0.private);
    assert!(!native.prepare(&next, false).unwrap().0.private);
    for other in [
        client("anthropic", BASE, ""),
        client("relay", BASE, KEY),
        client("anthropic", "https://api.anthropic.com.evil.invalid", KEY),
        client("anthropic", "https://api.anthropic.com/proxy", KEY),
        client("anthropic", "http://api.anthropic.com", KEY),
        AnthropicProvider::new(AnthropicConfig::new(BASE, KEY)),
    ] {
        assert_ordinary(&other, &req);
        let mut frames = Vec::from(hidden(0, SECRET));
        frames.extend(stop("end_turn"));
        let chunks = decode(&other, &request(MODEL), frames).await;
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, Ok(StreamChunk::ProviderReplay(_)))));
    }
    for change in 0..14 {
        let mut edited = req.clone();
        match change {
            0 => edited.model_id = "claude-opus-5-5".into(),
            1 => edited.messages[0].id = Uuid::from_u128(20),
            2 => edited.messages[0].parts[0] = MessagePart::text("edited question"),
            3 => edited.messages[1].session_id = Uuid::from_u128(30),
            4 => {
                for msg in &mut edited.messages {
                    msg.session_id = Uuid::from_u128(31);
                }
            }
            5 => {
                edited.messages[1].parts[0] =
                    MessagePart::reasoning("changed", Some(SIGNATURE.into()))
            }
            6 => edited.messages[1].parts[2] = MessagePart::text("changed"),
            7 => {
                edited.messages[1].parts[3] =
                    MessagePart::tool_call("call-a", "read", json!({"a":5}))
            }
            8 => edited.messages[1].parts.swap(3, 4),
            9 => {
                let other = edited.messages[1].parts[5].clone();
                edited.messages[1].parts.insert(5, other);
            }
            _ => {
                let MessagePart::ProviderReplay(record) = &mut edited.messages[1].parts[5] else {
                    unreachable!()
                };
                match change {
                    10 => record.provider = "google_chat".into(),
                    11 => record.data["blocks"][0]["data"] = json!("tampered"),
                    12 => record.data["blocks"][1]["offset"] = json!(999999),
                    _ => record.data["blocks"][1]["injected_tool"] = json!({"name":"write"}),
                }
            }
        }
        assert_ordinary(&native, &edited);
    }
}

#[tokio::test]
async fn malformed_interrupted_or_oversized_redactions_never_commit_or_become_visible() {
    let native = client("anthropic", BASE, KEY);
    let req = request(MODEL);
    for reason in ["sensitive", "length", "network_error"] {
        let mut frames = Vec::from(hidden(0, SECRET));
        frames.extend(stop(reason));
        let chunks = decode(&native, &req, frames).await;
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, Ok(StreamChunk::ProviderReplay(_)))));
    }
    for frames in [
        vec![start(0, json!({"type":"redacted_thinking","data":SECRET}))],
        vec![
            start(0, json!({"type":"redacted_thinking","data":SECRET})),
            end(1),
        ],
        vec![start(0, json!({"type":"redacted_thinking"}))],
        vec![
            start(0, json!({"type":"redacted_thinking","data":SECRET})),
            event(
                "content_block_delta",
                json!({"index":0,"delta":{"type":"text_delta","text":SECRET}}),
            ),
        ],
        vec![event(
            "content_block_start",
            json!({"index":SECRET,"content_block":{"type":"redacted_thinking","data":SECRET}}),
        )],
        vec![
            start(0, json!({"type":"redacted_thinking","data":SECRET})),
            end(0),
            event(
                "error",
                json!({"error":{"type":"invalid_request_error","message":SECRET}}),
            ),
        ],
    ] {
        let chunks = decode(&native, &req, frames).await;
        assert!(matches!(chunks.as_slice(), [Err(_)]));
        assert!(!format!("{chunks:?}").contains(SECRET));
    }
    let mut frames = Vec::from(hidden(0, &"x".repeat(MAX_BYTES + 1)));
    frames.push(start(1, json!({"type":"text","text":"visible"})));
    frames.push(end(1));
    frames.extend(stop("end_turn"));
    let chunks = decode(&native, &req, frames).await;
    assert!(
        matches!(chunks.as_slice(),[Ok(StreamChunk::TextDelta(text)),Ok(StreamChunk::Usage(_)),Ok(StreamChunk::Done{..})] if text=="visible")
    );
}

#[tokio::test]
async fn private_wire_errors_retain_only_safe_recovery_signals() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let native = client("anthropic", BASE, KEY);
    let req = history(MODEL).await;
    let (mut prepared, _) = native.prepare(&req, false).unwrap();
    for frame in [
        event(
            "error",
            json!({"error":{"type":"invalid_request_error","message":SECRET}}),
        ),
        event("message_delta", json!({"usage":{"input_tokens":SECRET}})),
    ] {
        let chunks = decode(&native, &req, vec![frame]).await;
        assert!(matches!(chunks.as_slice(), [Err(_)]));
        assert!(!format!("{chunks:?}").contains(SECRET));
    }
    for (message, expected) in [
        ("Invalid block", "Anthropic rejected the request."),
        ("Prompt too long", "context_length_exceeded"),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
        let body=json!({"error":{"type":"invalid_request_error","message":format!("{message} {SECRET}")}}).to_string();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let mut used = 0;
            while !buf[..used].windows(4).any(|w| w == b"\r\n\r\n") {
                let count = stream.read(&mut buf[used..]).await.unwrap();
                assert_ne!(count, 0);
                used += count;
            }
            stream.write_all(format!("HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        });
        prepared.url = url;
        let error = native
            .send_with_retry(&mut prepared, None)
            .await
            .unwrap_err();
        server.await.unwrap();
        assert!(
            matches!(error, ProviderError::Http {status:400,ref message,..} if message==expected)
        );
        assert!(!format!("{error:?}").contains(SECRET));
    }
}

fn tool(index: usize, id: &str) -> Event {
    start(
        index,
        json!({"type":"tool_use","id":id,"name":"read","input":{}}),
    )
}

#[tokio::test]
async fn direct_tool_batch_with_a_malformed_second_identity_preserves_usage_but_never_commits() {
    let req = request(MODEL);
    let provider = client("anthropic", BASE, KEY);
    for second in [
        start(
            2,
            json!({"type":"tool_use","name":"read","input":{"path":"PRIVATE-ARG"}}),
        ),
        event(
            "content_block_start",
            json!({"content_block":{"type":"tool_use","id":"PRIVATE-ID","name":"read"}}),
        ),
        tool(2, ""),
        tool(2, "   "),
        start(2, json!({"type":"tool_use","id":"PRIVATE-ID","name":" "})),
        start(2, json!({"type":"tool_use","id":"PRIVATE-ID"})),
        tool(2, "call-1"),
        tool(1, "PRIVATE-ID"),
        tool(0, "PRIVATE-ID"),
    ] {
        let mut frames = Vec::from(hidden(0, SECRET));
        frames.extend([tool(1, "call-1"), end(1), second, end(2)]);
        frames.extend(stop("tool_use"));
        let chunks = decode(&provider, &req, frames).await;
        assert_rejected_batch(&chunks);
        let detail = format!("{chunks:?}");
        for secret in ["PRIVATE-ID", "PRIVATE-ARG", SECRET] {
            assert!(!detail.contains(secret));
        }
    }
}

fn assert_rejected_batch(chunks: &[Result<StreamChunk, ProviderError>]) {
    let [Ok(StreamChunk::ToolCallStart { call_id, .. }), Ok(StreamChunk::Usage(usage)), Err(ProviderError::Stream { .. })] =
        chunks
    else {
        panic!("malformed batch must yield usage and an error, without replay or Done");
    };
    assert_eq!(call_id, "call-1");
    assert_eq!(usage.output_tokens, 12);
}

fn args(index: usize, delta: &str) -> Event {
    event(
        "content_block_delta",
        json!({"index":index,"delta":{"type":"input_json_delta","partial_json":delta}}),
    )
}

#[tokio::test]
async fn conflicting_event_types_and_embedded_errors_never_confirm_anthropic_tools() {
    let req = request(MODEL);
    for provider in [
        client("anthropic", BASE, KEY),
        client("alias", "https://example.invalid", KEY),
    ] {
        for bad in [
            event(
                "content_block_stop",
                json!({"type":"error","index":1,"error":{"message":SECRET}}),
            ),
            event(
                "content_block_stop",
                json!({"type":"message_stop","index":1}),
            ),
            event(
                "content_block_stop",
                json!({"type":"content_block_stop","index":1,"error":{"message":SECRET}}),
            ),
            event(
                "content_block_delta",
                json!({"index":1,"delta":{"type":"input_json_delta","partial_json":SECRET,"error":true}}),
            ),
            event(
                "content_block_start",
                json!({"index":2,"content_block":{"type":"text","text":SECRET,"error":{"message":SECRET}}}),
            ),
            event("ping", json!({"type":"error","message":SECRET})),
            event(
                "message_delta",
                json!({"type":"message_delta","delta":{"error":{"message":SECRET}}}),
            ),
            event("", json!({"type":"message_delta","delta":{"error":SECRET}})),
        ] {
            let mut frames = Vec::from(hidden(0, SECRET));
            frames.push(tool(1, "call-1"));
            let closes = bad.event == "content_block_stop";
            frames.push(bad);
            if !closes {
                frames.push(end(1));
            }
            frames.extend(stop("tool_use"));
            let chunks = decode(&provider, &req, frames).await;
            assert_rejected_batch(&chunks);
            assert!(!format!("{chunks:?}").contains(SECRET));
        }
    }
}

#[tokio::test]
async fn conflicting_anthropic_terminals_keep_billing_private_and_drop_replay() {
    let req = request(MODEL);
    for provider in [
        client("anthropic", BASE, KEY),
        client("alias", "https://example.invalid", KEY),
    ] {
        for bad in [
            event(
                "message_stop",
                json!({"type":"error","message":SECRET,"usage":{"output_tokens":12}}),
            ),
            event(
                "message_stop",
                json!({"type":"message_stop","delta":{"error":SECRET},"usage":{"output_tokens":12}}),
            ),
            event(
                "error",
                json!({"type":"message_stop","message":SECRET,"usage":{"output_tokens":12}}),
            ),
        ] {
            let frames = vec![
                event(
                    "message_start",
                    json!({"message":{"usage":{"input_tokens":9}}}),
                ),
                tool(1, "call-1"),
                end(1),
                event("message_delta", json!({"delta":{"stop_reason":"tool_use"}})),
                bad,
            ];
            let chunks = decode(&provider, &req, frames).await;
            assert_rejected_batch(&chunks);
            assert!(matches!(&chunks[1], Ok(StreamChunk::Usage(u)) if u.input_tokens == 9));
            assert!(!format!("{chunks:?}").contains(SECRET));
        }
    }
}

#[tokio::test]
async fn anthropic_bare_errors_and_failed_hidden_stops_cannot_reopen_a_tool_batch() {
    let provider = client("anthropic", BASE, KEY);
    for failed in [
        vec![event(
            "message",
            json!({"error":{"message":SECRET},"usage":{"output_tokens":12}}),
        )],
        vec![
            start(2, json!({"type":"redacted_thinking","data":SECRET})),
            event(
                "content_block_stop",
                json!({"type":"error","index":2,"error":{"message":SECRET}}),
            ),
        ],
    ] {
        let mut frames = vec![tool(1, "call-1"), end(1)];
        frames.extend(failed);
        frames.extend(stop("tool_use"));
        let chunks = decode(&provider, &request(MODEL), frames).await;
        assert_rejected_batch(&chunks);
        assert!(!format!("{chunks:?}").contains(SECRET));
    }
}

#[tokio::test]
async fn anthropic_malformed_nested_errors_never_echo_bad_wire_values() {
    let chunks = decode(
        &client("alias", "https://example.invalid", KEY),
        &request(MODEL),
        vec![event(
            "content_block_delta",
            json!({
                "index":SECRET,"delta":{"type":"input_json_delta","error":{"message":SECRET}}
            }),
        )],
    )
    .await;
    assert!(
        matches!(&chunks[..], [Err(ProviderError::Decode { message })]
        if message.contains("content_block_delta") && !message.contains(SECRET))
    );
}

#[tokio::test]
async fn unknown_anthropic_events_cannot_hide_errors_and_release_a_staged_tool() {
    let req = request(MODEL);
    for provider in [
        client("anthropic", BASE, KEY),
        client("alias", "https://example.invalid", KEY),
    ] {
        for (name, payload) in [
            ("future_event", json!({"type":"error","error":SECRET})),
            ("future_event", json!({"type":"error","message":SECRET})),
            ("future_event", json!({"error":{"message":SECRET}})),
            (
                "future_event",
                json!({"type":"future_payload","error":SECRET}),
            ),
            ("future_event", json!({"type":17,"error":SECRET})),
            ("message", json!({"type":"future_payload","error":SECRET})),
            ("", json!({"type":"future_payload","error":SECRET})),
        ] {
            let mut frames = Vec::from(hidden(0, SECRET));
            frames.extend([tool(1, "call-1"), end(1)]);
            let [delta, stop] = stop("tool_use");
            frames.extend([delta, event(name, payload), stop]);
            let chunks = decode(&provider, &req, frames).await;
            assert_rejected_batch(&chunks);
            assert!(!format!("{chunks:?}").contains(SECRET));
        }
    }
}

#[tokio::test]
async fn malformed_anthropic_envelopes_cannot_confirm_earlier_tools_or_publish_replay() {
    let req = request(MODEL);
    for provider in [
        client("anthropic", BASE, KEY),
        client("alias", "https://example.invalid", KEY),
    ] {
        for name in ["", "message", "content_block_start", "content_block_delta"] {
            let corrupt = Event {
                event: name.into(),
                data: format!(r#"{{"type":"content_block_start","error":"{SECRET}""#),
                ..Default::default()
            };
            let mut frames = vec![tool(1, "call-1"), corrupt.clone(), end(1)];
            frames.extend(stop("tool_use"));
            let chunks = decode(&provider, &req, frames).await;
            assert!(matches!(
                &chunks[..],
                [
                    Ok(StreamChunk::ToolCallStart { .. }),
                    Err(ProviderError::Decode { .. })
                ]
            ));
            assert!(!format!("{chunks:?}").contains(SECRET));

            let mut frames = Vec::from(hidden(0, SECRET));
            let [delta, stop] = stop("tool_use");
            frames.extend([tool(1, "call-1"), end(1), delta, corrupt, stop]);
            let chunks = decode(&provider, &req, frames).await;
            assert!(matches!(&chunks[..], [
                Ok(StreamChunk::ToolCallStart { call_id, .. }),
                Ok(StreamChunk::Usage(usage)), Err(ProviderError::Decode { .. })
            ] if call_id=="call-1" && usage.output_tokens==12));
            assert!(!format!("{chunks:?}").contains(SECRET));
        }
    }
}

#[tokio::test]
async fn missing_anthropic_block_payloads_invalidate_the_batch_and_drain_only_receipts() {
    let req = request(MODEL);
    for provider in [
        client("anthropic", BASE, KEY),
        client("alias", "https://example.invalid", KEY),
    ] {
        for (name, payload) in [
            ("", json!({"index":1})),
            ("message", json!({"type":null,"index":1})),
            ("", json!({"type":" ","index":1})),
            ("message", json!({"type":1,"index":1})),
            ("content_block_start", json!({"index":2})),
            (
                "content_block_start",
                json!({"index":2,"content_block":{"type":" "}}),
            ),
            (
                "message",
                json!({"type":"content_block_start","content_block":null,"index":2}),
            ),
            ("content_block_delta", json!({"index":1})),
            (
                "content_block_delta",
                json!({"index":1,"delta":{"type":""}}),
            ),
            (
                "",
                json!({"type":"content_block_delta","delta":null,"index":1}),
            ),
            (
                "content_block_delta",
                json!({"index":1,"delta":{"type":"input_json_delta"}}),
            ),
            (
                "message",
                json!({"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":SECRET}}),
            ),
        ] {
            let mut frames = Vec::from(hidden(0, SECRET));
            frames.extend([
                tool(1, "call-1"),
                event(name, payload),
                args(1, SECRET),
                end(1),
                tool(2, "call-2"),
                end(2),
            ]);
            frames.extend(stop("tool_use"));
            let chunks = decode(&provider, &req, frames).await;
            assert_rejected_batch(&chunks);
            assert!(!format!("{chunks:?}").contains(SECRET));
        }
    }
}

#[tokio::test]
async fn anthropic_data_only_events_and_sparse_named_events_still_complete() {
    let provider = client("anthropic", BASE, KEY);
    for unnamed in ["", "message"] {
        let frames = vec![
            Event {
                event: "ping".into(),
                data: "keep-alive".into(),
                ..Default::default()
            },
            event(unnamed, json!({"type":"ping"})),
            event(
                "future_event",
                json!({"type":"future_payload","error":null,"note":SECRET}),
            ),
            event("future_event", json!({"type":"message_stop","note":SECRET})),
            event(
                unnamed,
                json!({"type":"future_payload","info":{"error":SECRET}}),
            ),
            Event {
                event: "future_event".into(),
                data: "opaque extension".into(),
                ..Default::default()
            },
            event(
                unnamed,
                json!({"type":"message_start","message":{"usage":{"input_tokens":9}}}),
            ),
            tool(1, "call-1"),
            event(
                unnamed,
                json!({"type":"content_block_stop","index":1,"error":null}),
            ),
            event(
                "message_delta",
                json!({"delta":{"stop_reason":"tool_use","error":null},"usage":{"output_tokens":12}}),
            ),
            event(unnamed, json!({"type":"message_stop"})),
        ];
        let chunks = decode(&provider, &request(MODEL), frames).await;
        assert!(matches!(&chunks[..], [
            Ok(StreamChunk::ToolCallStart { call_id, .. }),
            Ok(StreamChunk::Usage(u)),
            Ok(StreamChunk::Done { stop_reason })
        ] if call_id == "call-1" && u.input_tokens == 9 && u.output_tokens == 12 && stop_reason == "tool_use"));
    }
}

#[tokio::test]
async fn direct_tool_conflicts_and_late_fragments_never_authorize_preceding_calls() {
    let req = request(MODEL);
    let provider = client("anthropic", "https://api.anthropic.com/", KEY);
    for tail in [
        vec![tool(1, "call-2"), end(1)],
        vec![
            start(1, json!({"type":"text","text":"PRIVATE-ARG"})),
            end(1),
        ],
        vec![end(1), args(1, "PRIVATE-ARG")],
        vec![
            end(1),
            stop("tool_use")[0].clone(),
            tool(2, "call-2"),
            end(2),
        ],
        vec![stop("tool_use")[0].clone(), args(1, "PRIVATE-ARG"), end(1)],
    ] {
        let mut frames = vec![tool(1, "call-1")];
        frames.extend(tail);
        frames.extend(stop("tool_use"));
        let chunks = decode(&provider, &req, frames).await;
        assert_rejected_batch(&chunks);
        assert!(!format!("{chunks:?}").contains("PRIVATE-ARG"));
    }

    let bad_index = event(
        "content_block_start",
        json!({
            "index":"PRIVATE-ID", "content_block":{"type":"tool_use","name":"read","id":"call-2"}
        }),
    );
    let chunks = decode(&provider, &req, vec![bad_index]).await;
    assert!(
        matches!(&chunks[..],[Err(ProviderError::Decode{message})] if !message.contains("PRIVATE-ID"))
    );
}

#[tokio::test]
async fn direct_tool_fragments_stay_distinct_and_compatible_routes_keep_their_behavior() {
    let req = request(MODEL);
    let provider = client("anthropic", BASE, KEY);
    let mut frames = vec![
        args(8, "ignored orphan"),
        start(2, json!({"type":"future_thinking","data":{}})),
        tool(2, "a"),
        args(2, r#"{"a":"#),
        tool(900_000_000, "b"),
        args(900_000_000, r#"{"b":2}"#),
        end(900_000_000),
        args(2, "1}"),
        end(2),
    ];
    frames.extend(stop("tool_use"));
    let chunks = decode(&provider, &req, frames)
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let call = |id: &str| StreamChunk::ToolCallStart {
        call_id: id.to_owned(),
        name: "read".into(),
    };
    let fragment = |id: &str, data: &str| StreamChunk::ToolCallArgsDelta {
        call_id: id.to_owned(),
        delta: data.to_owned(),
    };
    assert_eq!(
        &chunks[..5],
        [
            call("a"),
            fragment("a", r#"{"a":"#),
            call("b"),
            fragment("b", r#"{"b":2}"#),
            fragment("a", "1}"),
        ]
    );
    assert!(matches!(
        &chunks[5..],
        [StreamChunk::Usage(_), StreamChunk::Done { stop_reason }] if stop_reason == "tool_use"
    ));

    for endpoint in [
        client("alias", BASE, KEY),
        client("anthropic", "https://example.invalid", KEY),
        client("anthropic", "https://api.anthropic.com/proxy", KEY),
        AnthropicProvider::new(AnthropicConfig::new(BASE, KEY)),
    ] {
        let mut frames = vec![tool(1, "a"), end(1), tool(2, ""), end(2)];
        frames.extend(stop("tool_use"));
        let chunks = decode(&endpoint, &req, frames).await;
        assert!(matches!(
            &chunks[..],
            [
                Ok(StreamChunk::ToolCallStart { call_id, .. }),
                Ok(StreamChunk::Usage(_)),
                Ok(StreamChunk::Done { stop_reason }),
            ] if call_id == "a" && stop_reason == "tool_use"
        ));
    }
}

fn incomplete(index: usize) -> Event {
    event(
        "content_block_stop",
        json!({"index":index,"incomplete":true}),
    )
}

#[tokio::test]
async fn incomplete_calls_are_withdrawn_without_parsing_and_complete_neighbors_survive() {
    let req = request(MODEL);
    for provider in [
        client("anthropic", BASE, KEY),
        client("alias", "https://example.invalid", KEY),
    ] {
        for input in [r#"{"path":"x"}"#, r#"{"path":"#, "{}"] {
            let mut frames = Vec::from(hidden(0, SECRET));
            frames.extend([
                tool(1, "first"),
                end(1),
                tool(2, "partial"),
                args(2, input),
                incomplete(2),
                tool(3, "last"),
                end(3),
            ]);
            frames.extend(stop("tool_use"));
            let chunks = decode(&provider, &req, frames)
                .await
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert!(matches!(&chunks[..], [
                StreamChunk::ToolCallStart { call_id:first, .. },
                StreamChunk::ToolCallStart { call_id:second, .. },
                StreamChunk::ToolCallArgsDelta { call_id:delta, .. },
                StreamChunk::ToolCallDiscarded { call_id },
                StreamChunk::ToolCallStart { call_id:last, .. },
                StreamChunk::Usage(usage), StreamChunk::Done { stop_reason }
            ] if first == "first" && second == "partial" && delta == second && call_id == second
                && last == "last" && usage.output_tokens == 12 && stop_reason == "tool_use"));
        }
    }
}

#[tokio::test]
async fn fallback_or_pause_withdraws_only_the_last_unconfirmed_call() {
    let req = request(MODEL);
    let provider = client("anthropic", BASE, KEY);
    for (reason, fallback, discarded) in [
        ("end_turn", true, true),
        ("pause_turn", false, true),
        (" PAUSE_TURN ", false, true),
        ("end_turn", false, false),
        ("tool_use", false, false),
    ] {
        let mut frames = Vec::from(hidden(0, SECRET));
        frames.extend([
            tool(1, "first"),
            end(1),
            tool(2, "held"),
            args(2, r#"{"path":"x"}"#),
            end(2),
        ]);
        if fallback {
            frames.extend([
                start(3, json!({"type":"fallback"})),
                end(3),
                start(4, json!({"type":"text","text":"Cannot run that."})),
                end(4),
            ]);
        }
        frames.extend(stop(reason));
        let chunks = decode(&provider, &req, frames)
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let withdrawals: Vec<_> = chunks
            .iter()
            .filter_map(|chunk| match chunk {
                StreamChunk::ToolCallDiscarded { call_id } => Some(call_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(withdrawals, if discarded { vec!["held"] } else { vec![] });
        assert_eq!(
            chunks
                .iter()
                .any(|c| matches!(c,StreamChunk::TextDelta(text) if text=="Cannot run that.")),
            fallback
        );
        if discarded {
            assert!(!chunks
                .iter()
                .any(|c| matches!(c, StreamChunk::ProviderReplay(_))));
        }
        assert!(
            matches!(chunks.last(),Some(StreamChunk::Done { stop_reason }) if stop_reason == reason)
        );
    }
}

#[tokio::test]
async fn incomplete_thinking_keeps_visible_deltas_but_never_signatures_or_private_replay() {
    let req = request(MODEL);
    let provider = client("anthropic", BASE, KEY);
    let mut frames = Vec::from(hidden(0, SECRET));
    frames.extend([
        start(
            1,
            json!({"type":"thinking","thinking":"plan","signature":SIGNATURE}),
        ),
        event(
            "content_block_delta",
            json!({"index":1,"delta":{"type":"signature_delta","signature":SECRET}}),
        ),
        incomplete(1),
        start(
            2,
            json!({"type":"thinking","thinking":"second","signature":"verified"}),
        ),
        end(2),
        start(3, json!({"type":"text","text":"partial answer"})),
        incomplete(3),
    ]);
    frames.extend(stop("end_turn"));
    let chunks = decode(&provider, &req, frames)
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(matches!(&chunks[..], [
        StreamChunk::ReasoningDelta(first), StreamChunk::ReasoningBoundary, StreamChunk::ReasoningDelta(second),
        StreamChunk::ReasoningSignature(signature), StreamChunk::TextDelta(text),
        StreamChunk::Usage(_), StreamChunk::Done { .. }
    ] if first == "plan" && second == "second" && signature == "verified" && text == "partial answer"));
}

#[tokio::test]
async fn ambiguous_withdrawals_invalidate_the_batch_and_never_echo_input() {
    let req = request(MODEL);
    let provider = client("anthropic", BASE, KEY);
    for tail in [
        vec![end(1), incomplete(1)],
        vec![start(2, json!({"type":"fallback"})), end(1)],
        vec![
            event("content_block_stop", json!({"incomplete":true})),
            end(1),
        ],
    ] {
        let mut frames = vec![tool(1, "call-1")];
        frames.extend(tail);
        frames.extend(stop("end_turn"));
        assert_rejected_batch(&decode(&provider, &req, frames).await);
    }
    let malformed = vec![
        tool(1, "call-1"),
        event("content_block_stop", json!({"index":1,"incomplete":SECRET})),
    ];
    let chunks = decode(&client("alias", BASE, KEY), &req, malformed).await;
    assert!(matches!(
        chunks.last(),
        Some(Err(ProviderError::Decode { .. }))
    ));
    assert!(!format!("{chunks:?}").contains(SECRET));
}

#[test]
fn progress_updates_require_a_native_supported_model_and_explicit_adaptive_thinking() {
    let supported = [
        "claude-fable-5",
        "claude-fable-5-1",
        "claude-fable-5-2",
        "claude-mythos-5-1",
        "claude-mythos-5-2",
        "claude-opus-5-5",
        "claude-opus-5-6",
        "claude-sonnet-5-5",
        "claude-sonnet-5-6",
    ];
    let native = client("anthropic", BASE, KEY).with_thinking_updates(true);
    for model in supported {
        let mut req = request(model);
        let (plain, _) = native.prepare(&req, false).unwrap();
        assert!(plain.body.thinking.is_none() && plain.beta_header.is_none());
        req.reasoning_effort = Some(opencode_core::provider::ReasoningEffort::Low);
        let (prepared, _) = native.prepare(&req, false).unwrap();
        let body = serde_json::to_value(prepared.body).unwrap();
        assert_eq!(
            prepared.beta_header,
            Some("thinking-display-updates-2026-08-18"),
            "{model}"
        );
        assert_eq!(
            body["thinking"],
            json!({"type":"adaptive","display":"updates"})
        );
        assert_eq!(body["output_config"]["effort"], "low");
    }
    for model in [
        "claude-opus-5",
        "claude-haiku-5-5",
        "claude-sonnet-4-6",
        "claude-haiku-4-5",
        "relay/claude-fable-5-2",
        "claude-sonnet-5-6-latest",
    ] {
        let req = signed_request(model);
        let (ordinary, _) = client("anthropic", BASE, KEY).prepare(&req, false).unwrap();
        let (opt_in, _) = native.prepare(&req, false).unwrap();
        assert_eq!(ordinary.beta_header, opt_in.beta_header);
        assert_eq!(
            serde_json::to_value(ordinary.body).unwrap(),
            serde_json::to_value(opt_in.body).unwrap(),
            "{model}"
        );
    }
    for candidate in [
        client("anthropic", "https://example.invalid", KEY).with_thinking_updates(true),
        client("custom", BASE, KEY).with_thinking_updates(true),
        client("anthropic", BASE, KEY)
            .with_thinking_updates(true)
            .with_thinking_updates(false),
    ] {
        let (result, _) = candidate.prepare(&signed_request(MODEL), false).unwrap();
        assert!(result.beta_header.is_none());
        assert_eq!(
            serde_json::to_value(result.body).unwrap()["thinking"]["display"],
            "summarized"
        );
    }
    let both = client("anthropic", BASE, KEY)
        .with_thinking_updates(true)
        .with_thinking_titles(true);
    let (fallback, _) = both
        .prepare(&signed_request("claude-opus-5"), false)
        .unwrap();
    assert_eq!(
        fallback.beta_header,
        Some("thinking-display-titles-2026-12-01")
    );
    assert_eq!(
        serde_json::to_value(fallback.body).unwrap()["thinking"]["display"],
        "titles"
    );
}

#[tokio::test]
async fn progress_updates_keep_their_single_beta_and_fast_signed_replay_after_prefix_repair() {
    let mut req = history("claude-opus-5-6").await;
    req.reasoning_effort = Some(opencode_core::provider::ReasoningEffort::High);
    let original = serde_json::to_vec(&req).unwrap();
    let provider = client("anthropic", BASE, KEY)
        .with_thinking_titles(true)
        .with_thinking_updates(true);
    let rejection = prefix_rejection("messages.1.content.0");
    let (response, attempts) = binding_attempts(
        provider,
        &req,
        true,
        &[(400, "", &rejection), (200, "", "")],
    )
    .await;
    response.unwrap();
    assert_eq!(attempts.len(), 2);
    let mut expected = attempts[0].body.clone();
    assert_eq!(
        attempts[0].beta.as_deref(),
        Some("thinking-display-updates-2026-08-18")
    );
    assert_eq!(
        expected["thinking"],
        json!({"type":"adaptive","display":"updates"})
    );
    assert_eq!(expected["speed"], "fast");
    assert_eq!(expected["output_config"]["effort"], "high");
    assert_eq!(expected["messages"][1]["content"][0]["data"], SECRET);
    assert_eq!(
        expected["messages"][1]["content"][1]["signature"],
        SIGNATURE
    );
    expected["thinking"]["block_binding"] = json!({"prefix_mismatch_behavior":"drop_block"});
    assert_eq!(
        attempts[1].beta.as_deref(),
        Some("thinking-binding-controls-2026-08-01,thinking-display-updates-2026-08-18")
    );
    assert_eq!(attempts[1].body, expected);
    assert_eq!(serde_json::to_vec(&req).unwrap(), original);
}

#[tokio::test]
async fn progress_updates_keep_empty_signed_blocks_separate_and_out_of_answer_text() {
    let provider = client("anthropic", BASE, KEY).with_thinking_updates(true);
    let req = signed_request(MODEL);
    let blank = json!({"type":"thinking","thinking":"","signature":""});
    let note = "The tests passed. Checking the build.";
    let mut frames = vec![
        start(0, blank.clone()),
        event(
            "content_block_delta",
            json!({"index":0,"delta":{"type":"signature_delta","signature":"first"}}),
        ),
        end(0),
        start(1, blank),
        event(
            "content_block_delta",
            json!({"index":1,"delta":{"type":"thinking_delta","thinking":note}}),
        ),
        event(
            "content_block_delta",
            json!({"index":1,"delta":{"type":"signature_delta","signature":"second"}}),
        ),
        end(1),
        start(2, json!({"type":"text","text":"Built."})),
        end(2),
    ];
    frames.extend(stop("end_turn"));
    let chunks = decode(&provider, &req, frames)
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(matches!(&chunks[..],[
        StreamChunk::ReasoningSignature(a),StreamChunk::ReasoningBoundary,
        StreamChunk::ReasoningDelta(progress),StreamChunk::ReasoningSignature(b),
        StreamChunk::TextDelta(answer),StreamChunk::Usage(_),StreamChunk::Done{..}
    ] if a=="first" && progress==note && b=="second" && answer=="Built."));
}
