use super::super::{OpenAiCompatConfig, ProviderTimeouts};
use super::*;
use opencode_core::{Message as Row, MessagePart, Role, ToolDefinition};
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::handshake::server::{Request, Response},
    WebSocketStream,
};

const LIMIT: Duration = Duration::from_secs(6);
const TOKEN: &str = "local-test-only";

fn client() -> OpenAiCompatProvider {
    OpenAiCompatProvider::with_responses_transport(
        OpenAiCompatConfig {
            base_url: ENDPOINT.into(),
            api_key: TOKEN.into(),
        },
        vec![],
        true,
    )
    .with_provider_id("openai")
}

fn request(id: Uuid, text: &str) -> CompletionRequest {
    CompletionRequest {
        model_id: "gpt-4.1".into(),
        system_prompt: "trusted fixture".into(),
        messages: vec![Row::text(id, Role::User, text, 1)],
        tools: vec![],
        max_tokens: 400,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: vec![],
    }
}

fn url(listener: &TcpListener) -> String {
    format!("http://{}/v1/responses", listener.local_addr().unwrap())
}

async fn open(listener: &TcpListener) -> WebSocketStream<TcpStream> {
    let (tcp, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
    accept_hdr_async(tcp, |req: &Request, response: Response| {
        assert_eq!(req.uri().path(), "/v1/responses");
        assert_eq!(req.headers()["authorization"], format!("Bearer {TOKEN}"));
        Ok(response)
    })
    .await
    .unwrap()
}

async fn incoming(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let body = raw_incoming(socket).await;
    assert!(body.get("previous_response_id").is_none());
    body
}

async fn raw_incoming(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let message = timeout(LIMIT, async {
        loop {
            let msg = socket.next().await.unwrap().unwrap();
            if !msg.is_pong() {
                break msg;
            }
        }
    })
    .await
    .unwrap();
    let raw = message.to_text().unwrap();
    let body: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(body["type"], "response.create");
    assert_eq!(body["store"], false);
    assert!(body.get("stream").is_none() && body.get("background").is_none());
    assert!(Uuid::parse_str(body["stream_id"].as_str().unwrap()).is_ok());
    assert!(!raw.contains(TOKEN));
    body
}

async fn send(socket: &mut WebSocketStream<TcpStream>, mut event: Value, stream: &Value) {
    event["stream_id"] = stream.clone();
    socket
        .send(Message::Text(event.to_string().into()))
        .await
        .unwrap();
}

async fn begin(
    provider: &OpenAiCompatProvider,
    url: &str,
    request: CompletionRequest,
) -> ProviderStream {
    let (endpoint, protocol, mut body) = provider.prepare(&request, false).unwrap();
    let plan = provider
        .stage_tool_additions(&endpoint, &request, &mut body)
        .map(Box::new);
    let key = eligible("openai", &endpoint, &request, &body).unwrap();
    let pool = provider.socket.as_ref().unwrap();
    let connection = timeout(LIMIT, pool.acquire(key, url, TOKEN, provider.timeouts))
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let stream = connection.start(provider, protocol, body).await.unwrap();
    provider.tool_history.watch(stream, plan)
}

#[test]
fn websocket_requires_direct_endpoint_stateless_session_and_explicit_opt_in() {
    let id = Uuid::new_v4();
    let mut req = request(id, "one");
    let provider = client();
    let (url, _, body) = provider.prepare(&req, false).unwrap();
    assert!(OpenAiCompatProvider::new(provider.config.clone())
        .socket
        .is_none());
    let custom = OpenAiCompatConfig {
        base_url: format!("{url}/gateway"),
        api_key: "".into(),
    };
    assert!(
        OpenAiCompatProvider::with_responses_transport(custom, vec![], true)
            .socket
            .is_none()
    );
    assert!(eligible("openai", &url, &req, &body).is_some());
    let local = OpenAiCompatProvider::with_responses_transport(
        OpenAiCompatConfig {
            base_url: "http://localhost:1234/v1/responses".into(),
            api_key: "local-no-key".into(),
        },
        vec![],
        true,
    )
    .with_provider_id("openai");
    assert!(local.socket.is_none());
    let (local_url, _, local_body) = local.prepare(&req, false).unwrap();
    assert!(eligible("openai", &local_url, &req, &local_body).is_none());
    assert!(eligible("gateway", &url, &req, &body).is_none());
    assert!(eligible("openai", &format!("{url}?api-version=any"), &req, &body).is_none());
    for key in [
        "store",
        "conversation",
        "previous_response_id",
        "background",
        "model",
        "input",
    ] {
        let mut unsafe_body = body.clone();
        unsafe_body[key] = json!(true);
        assert!(eligible("openai", &url, &req, &unsafe_body).is_none());
    }
    req.messages
        .push(Row::text(Uuid::new_v4(), Role::Assistant, "another", 1));
    assert!(eligible("openai", &url, &req, &body).is_none());
    assert!(eligible("openai", &url, &request(Uuid::nil(), "test"), &body).is_none());
}

#[tokio::test]
async fn reuses_only_the_same_owner_after_success_with_distinct_stream_ids() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        let mut previous = Value::Null;
        for prompts in [vec!["one", "two"], vec!["foreign"]] {
            let mut socket = open(&listener).await;
            for prompt in prompts {
                let body = incoming(&mut socket).await;
                let lane = &body["stream_id"];
                assert_ne!(&previous, lane);
                previous = lane.clone();
                assert!(body["input"].to_string().contains(prompt));
                socket.send(Message::Ping(vec![1, 2].into())).await.unwrap();
                send(
                    &mut socket,
                    json!({"type":"response.created","response":{"id":"resp"}}),
                    lane,
                )
                .await;
                send(&mut socket,json!({"type":"response.output_text.delta","output_index":0,"item_id":"m","delta":"he"}),lane).await;
                send(&mut socket,json!({"type":"response.completed","response":{"id":"resp","status":"completed","usage":{"input_tokens":14,"output_tokens":5},"output":[{"type":"message","id":"m","content":[{"type":"output_text","text":"hello"}]}]}}),lane).await;
            }
        }
    });
    let client = client();
    let id = Uuid::new_v4();
    for (owner, prompt) in [(id, "one"), (id, "two"), (Uuid::new_v4(), "foreign")] {
        let stream = begin(&client, &endpoint, request(owner, prompt)).await;
        let chunks: Vec<_> = timeout(LIMIT, stream.collect()).await.unwrap();
        let text: String = chunks
            .iter()
            .filter_map(|c| match c.as_ref().unwrap() {
                StreamChunk::TextDelta(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "hello");
        assert!(chunks.iter().any(|item|matches!(item,Ok(StreamChunk::Usage(usage)) if usage.input_tokens==14 && usage.output_tokens==5)));
        assert!(
            matches!(chunks.last(),Some(Ok(StreamChunk::Done{stop_reason}))if stop_reason=="stop")
        );
    }
    worker.await.unwrap();
}

#[tokio::test]
async fn failed_or_interleaved_responses_never_replay_a_tool_or_expose_a_different_lane() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        for case in 0..4 {
            let mut socket = open(&listener).await;
            let body = incoming(&mut socket).await;
            let lane = &body["stream_id"];
            send(&mut socket,json!({"type":"response.output_item.added","output_index":0,
                "item":{"type":"function_call","id":"a","name":"read","call_id":"inv","arguments":""}}),lane).await;
            match case{
                0=>send(&mut socket,json!({"type":"response.failed","response":{"error":{"message":"private-token"},"usage":{"input_tokens":9,"output_tokens":3}}}),lane).await,
                1=>send(&mut socket,json!({"type":"response.output_text.delta","delta":"private-token","output_index":1}),&json!("foreign")).await,
                2=>socket.send(Message::Text("not-json-private-token".into())).await.unwrap(),
                _=>socket.close(None).await.unwrap()
            }
        }
    });
    let provider = client();
    let id = Uuid::new_v4();
    for case in 0..4 {
        let stream = begin(&provider, &endpoint, request(id, "one sensitive call")).await;
        let chunks: Vec<_> = timeout(LIMIT, stream.collect()).await.unwrap();
        assert!(matches!(
            chunks.last(),
            Some(Err(ProviderError::Stream { .. }))
        ));
        assert!(!format!("{chunks:?}").contains("private-token"));
        assert_eq!(chunks.len(), 1 + usize::from(case == 0));
        if case == 0 {
            assert!(
                matches!(&chunks[0],Ok(StreamChunk::Usage(usage))if usage.input_tokens==9 && usage.output_tokens==3)
            );
        }
    }
    timeout(LIMIT, worker).await.unwrap().unwrap();
}

#[tokio::test]
async fn capability_fallback_is_pre_delivery_only_and_rejects_redirects_and_auth_errors() {
    for status in [307, 401, 403, 429, 426, 404, 101] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = url(&listener);
        let worker = tokio::spawn(async move {
            let (mut read, _) = listener.accept().await.unwrap();
            let mut bytes = vec![0u8; 4096];
            let mut n = 0;
            while !bytes[..n].ends_with(b"\r\n\r\n") {
                let got = read.read(&mut bytes[n..]).await.unwrap();
                assert!(got > 0);
                n += got;
            }
            let request = std::str::from_utf8(&bytes[..n]).unwrap();
            assert!(request.starts_with("GET /v1/responses HTTP/1.1"));
            assert!(!request.contains("secret input"));
            read.write_all(format!("HTTP/1.1 {status} Refused\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: wrong\r\nLocation: /elsewhere\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
        });
        let provider = client();
        let pool = provider.socket.as_ref().unwrap();
        let key = || Key {
            session: Uuid::new_v4(),
            model: "gpt-4.1".into(),
        };
        let answer = pool
            .acquire(key(), &endpoint, TOKEN, ProviderTimeouts::default())
            .await;
        if matches!(status, 307 | 401 | 403 | 429) {
            assert!(matches!(answer,Err(ProviderError::Http{status:actual,..})if actual==status));
        } else {
            assert!(matches!(answer, Ok(None)));
            assert!(matches!(
                pool.acquire(key(), &endpoint, TOKEN, ProviderTimeouts::default())
                    .await,
                Ok(None)
            ));
        }
        worker.await.unwrap();
    }
}

#[tokio::test]
async fn idle_and_abandoned_requests_release_capacity_even_with_transport_only_progress() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        for _ in 0..6 {
            let mut socket = open(&listener).await;
            let _ = incoming(&mut socket).await;
            let _ = socket.send(Message::Ping(vec![9].into())).await;
            timeout(LIMIT, async {
                while let Some(Ok(msg)) = socket.next().await {
                    assert!(msg.is_pong() || msg.is_close());
                }
            })
            .await
            .unwrap();
        }
    });
    let mut provider = client();
    provider.timeouts.stream_idle = Duration::from_millis(150);
    for i in 0..6 {
        let mut stream = begin(&provider, &endpoint, request(Uuid::new_v4(), "hello")).await;
        if i == 0 {
            assert!(
                matches!(stream.next().await,Some(Err(ProviderError::Stream{message})) if message.contains("Timed out"))
            );
            assert!(stream.next().await.is_none());
        }
        drop(stream);
    }
    timeout(LIMIT, worker).await.unwrap().unwrap();
}

#[tokio::test]
async fn saturated_pool_never_queues_behind_an_unfinished_turn_or_shares_a_live_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        let mut sessions = Vec::new();
        for _ in 0..4 {
            let mut socket = open(&listener).await;
            let _ = incoming(&mut socket).await;
            sessions.push(socket);
        }
        sessions
    });
    let provider = client();
    let owner = Uuid::new_v4();
    let mut active = Vec::new();
    for _ in 0..4 {
        active.push(begin(&provider, &endpoint, request(owner, "busy")).await);
    }
    let sockets = timeout(LIMIT, worker).await.unwrap().unwrap();
    let pool = provider.socket.as_ref().unwrap();
    let key = Key {
        session: owner,
        model: "gpt-4.1".into(),
    };
    assert!(timeout(
        LIMIT,
        pool.acquire(key, &endpoint, TOKEN, provider.timeouts)
    )
    .await
    .unwrap()
    .unwrap()
    .is_none());
    drop(active);
    for mut socket in sockets {
        assert!(!matches!(
            timeout(LIMIT, socket.next()).await.unwrap(),
            Some(Ok(Message::Text(_)))
        ));
    }
}

#[test]
fn serialized_size_includes_escaping_and_envelope_before_connection() {
    assert!(fits(&json!({"input":"one"})));
    assert!(!fits(&Value::String("\n".repeat(MAX_EVENT / 2))));
}

fn tool_request(id: Uuid) -> CompletionRequest {
    let mut first = request(id, "can you read this?");
    first.tools = vec![ToolDefinition::new(
        "read",
        "read a file",
        json!({"type":"object"}),
    )];
    first
}

fn function(call: &str) -> Value {
    json!({"type":"function_call","id":format!("fc_{call}"),"name":"read","call_id":call,
        "arguments":"{ \"n\": 1 }","status":"completed"})
}

fn completed(id: &str, items: Value) -> Value {
    json!({"type":"response.completed","response":{"id":id,"status":"completed","output":items}})
}

fn missing() -> Value {
    json!({"type":"error","status":400,"error":{
        "type":"invalid_request_error","code":"previous_response_not_found",
        "message":"Previous response not found.","param":"previous_response_id"}})
}

fn append(
    req: &mut CompletionRequest,
    id: Uuid,
    call: &str,
    replay: Option<opencode_core::ProviderReplay>,
) {
    let mut parts = vec![MessagePart::tool_call(call, "read", json!({"n":1}))];
    if let Some(record) = replay {
        parts.push(MessagePart::ProviderReplay(record));
    }
    req.messages.push(Row::new(id, Role::Assistant, parts, 2));
    req.messages.push(Row::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result(
            call,
            "read",
            format!("observed {call}"),
            false,
            false,
        )],
        3,
    ));
}

async fn run_calls(
    provider: &OpenAiCompatProvider,
    endpoint: &str,
    req: &CompletionRequest,
) -> Option<opencode_core::ProviderReplay> {
    let stream = begin(provider, endpoint, req.clone()).await;
    let chunks: Vec<_> = timeout(LIMIT, stream.collect()).await.unwrap();
    assert!(
        matches!(chunks.last(),Some(Ok(StreamChunk::Done{stop_reason}))if stop_reason=="tool_calls"),
        "{chunks:?}"
    );
    assert_eq!(
        chunks
            .iter()
            .filter(|c| matches!(c, Ok(StreamChunk::ToolCallStart { .. })))
            .count(),
        1
    );
    chunks.into_iter().find_map(|chunk| match chunk.unwrap() {
        StreamChunk::ProviderReplay(record) => Some(record),
        _ => None,
    })
}

fn check_tail(body: &Value, id: &str, call: &str) {
    assert_eq!(body["previous_response_id"], id);
    assert_eq!(
        body["input"],
        json!([{"type":"function_call_output","call_id":call,"output":format!("observed {call}")}])
    );
}

#[tokio::test]
async fn encrypted_socket_items_return_only_with_the_unchanged_prompt() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        let mut socket = open(&listener).await;
        let first = incoming(&mut socket).await;
        let items = json!([
            {"type":"reasoning","id":"rs_1","encrypted_content":"private-state","summary":[]},
            function("a"),
        ]);
        send(
            &mut socket,
            completed("resp_first", items),
            &first["stream_id"],
        )
        .await;
        let suffix = raw_incoming(&mut socket).await;
        check_tail(&suffix, "resp_first", "a");
        // An explicit cache miss sends the full original history once.
        send(&mut socket, missing(), &suffix["stream_id"]).await;
        let mut observed = Vec::new();
        for id in ["resp_second", "resp_third"] {
            let body = incoming(&mut socket).await;
            let input = &body["input"];
            assert_eq!(
                input.as_array().unwrap().last().unwrap()["output"],
                "observed a"
            );
            observed.push(input.to_string().contains("private-state"));
            send(
                &mut socket,
                completed(id, json!([function("b")])),
                &body["stream_id"],
            )
            .await;
        }
        observed
    });
    let provider = client();
    let id = Uuid::new_v4();
    let mut req = tool_request(id);
    let proof = run_calls(&provider, &endpoint, &req).await.unwrap();
    append(&mut req, id, "a", Some(proof));
    run_calls(&provider, &endpoint, &req).await;
    req.messages[0].parts = vec![MessagePart::text("edited")];
    run_calls(&provider, &endpoint, &req).await;
    assert_eq!(
        timeout(LIMIT, worker).await.unwrap().unwrap(),
        [true, false]
    );
}

#[tokio::test]
async fn interrupted_native_socket_finish_discards_pending_replay_and_its_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        let output = json!([
            {"type":"reasoning","id":"rs_a","encrypted_content":"private-state","summary":[]},
            function("a"),
        ]);
        for outer in [true, false] {
            let mut socket = open(&listener).await;
            let body = incoming(&mut socket).await;
            assert!(!body.to_string().contains("private-state"));
            let mut event = completed("resp_bad", output.clone());
            if outer {
                event["native_finish_reason"] = json!("MAX_TOKENS");
            } else {
                event["response"]["native_finish_reason"] = json!({"private":true});
            }
            event["response"]["usage"] = json!({"input_tokens":12,"output_tokens":4});
            send(&mut socket, event, &body["stream_id"]).await;
            assert!(matches!(
                timeout(LIMIT, socket.next()).await.unwrap(),
                None | Some(Err(_)) | Some(Ok(Message::Close(_)))
            ));
        }
        let mut fresh = open(&listener).await;
        let body = incoming(&mut fresh).await;
        assert!(!body.to_string().contains("private-state"));
        let mut event = completed("resp_fresh", output);
        event["response"]["native_finish_reason"] = json!("tool_use");
        send(&mut fresh, event, &body["stream_id"]).await;
        let next = raw_incoming(&mut fresh).await;
        check_tail(&next, "resp_fresh", "a");
        send(
            &mut fresh,
            completed("resp_next", json!([function("b")])),
            &next["stream_id"],
        )
        .await;
    });
    let provider = client();
    let id = Uuid::new_v4();
    let mut request = tool_request(id);
    for _ in 0..2 {
        let stream = begin(&provider, &endpoint, request.clone()).await;
        let chunks: Vec<_> = timeout(LIMIT, stream.collect()).await.unwrap();
        assert!(matches!(&chunks[..], [
            Ok(StreamChunk::Usage(usage)), Err(ProviderError::Stream { .. })
        ] if usage.input_tokens == 12 && usage.output_tokens == 4));
        assert!(!format!("{chunks:?}").contains("private"));
    }
    let proof = run_calls(&provider, &endpoint, &request).await.unwrap();
    append(&mut request, id, "a", Some(proof));
    run_calls(&provider, &endpoint, &request).await;
    timeout(LIMIT, worker).await.unwrap().unwrap();
}

#[tokio::test]
async fn namespaced_socket_call_rejects_siblings_and_cannot_resume_or_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        let mut socket = open(&listener).await;
        let body = incoming(&mut socket).await;
        assert_eq!(body["tools"][0]["name"], "read");
        assert!(body["tools"][0].get("namespace").is_none());
        let mut other = function("b");
        other["namespace"] = json!("private-group");
        let mut event = completed("resp_bad", json!([function("a"), other]));
        event["response"]["usage"] = json!({"input_tokens":12,"output_tokens":4});
        send(&mut socket, event, &body["stream_id"]).await;
        assert!(matches!(
            timeout(LIMIT, socket.next()).await.unwrap(),
            None | Some(Err(_)) | Some(Ok(Message::Close(_)))
        ));

        let mut fresh = open(&listener).await;
        let body = incoming(&mut fresh).await;
        let mut call = function("c");
        call["namespace"] = Value::Null;
        send(
            &mut fresh,
            completed("resp_fresh", json!([call])),
            &body["stream_id"],
        )
        .await;
    });
    let provider = client();
    let request = tool_request(Uuid::new_v4());
    let stream = begin(&provider, &endpoint, request.clone()).await;
    let chunks: Vec<_> = timeout(LIMIT, stream.collect()).await.unwrap();
    assert!(matches!(&chunks[..], [
        Ok(StreamChunk::Usage(usage)), Err(ProviderError::Stream { .. })
    ] if usage.input_tokens == 12 && usage.output_tokens == 4));
    assert!(!format!("{chunks:?}").contains("private"));
    run_calls(&provider, &endpoint, &request).await;
    timeout(LIMIT, worker).await.unwrap().unwrap();
}

#[tokio::test]
async fn successive_tool_results_send_only_the_suffix_and_recover_the_exact_full_request_once() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        let mut socket = open(&listener).await;
        let first = incoming(&mut socket).await;
        send(
            &mut socket,
            completed("resp_first", json!([function("a")])),
            &first["stream_id"],
        )
        .await;
        let second = raw_incoming(&mut socket).await;
        check_tail(&second, "resp_first", "a");
        assert_ne!(second["stream_id"], first["stream_id"]);
        send(
            &mut socket,
            completed(
                "resp_next",
                json!([
                    {"type":"reasoning","id":"rs_a","encrypted_content":"opaque","summary":[]},
                    function("b")
                ]),
            ),
            &second["stream_id"],
        )
        .await;
        let third = raw_incoming(&mut socket).await;
        check_tail(&third, "resp_next", "b");
        assert_ne!(third["stream_id"], second["stream_id"]);
        send(&mut socket, missing(), &third["stream_id"]).await;
        let mut full = incoming(&mut socket).await;
        assert_ne!(full["stream_id"], third["stream_id"]);
        assert_eq!(full["input"].as_array().unwrap().len(), 6);
        assert_eq!(full["input"][0], first["input"][0]);
        assert_eq!(full["input"][3]["encrypted_content"], "opaque");
        assert_eq!(full["input"][5], third["input"][0]);
        send(&mut socket,completed("resp_last",json!([{"type":"message","id":"msg","content":[{"type":"output_text","text":"done"}]}])), &full["stream_id"]).await;
        full.as_object_mut().unwrap().remove("stream_id");
        full
    });
    let provider = client();
    let id = Uuid::new_v4();
    let mut req = tool_request(id);
    for call in ["a", "b"] {
        let replay = run_calls(&provider, &endpoint, &req).await;
        assert_eq!(replay.is_some(), call == "b");
        append(&mut req, id, call, replay);
    }
    let (_, _, mut expected) = provider.prepare(&req, false).unwrap();
    expected.as_object_mut().unwrap().remove("stream");
    expected["type"] = "response.create".into();
    let stream = begin(&provider, &endpoint, req).await;
    let chunks: Vec<_> = timeout(LIMIT, stream.collect()).await.unwrap();
    assert!(
        matches!(chunks.last(),Some(Ok(StreamChunk::Done{stop_reason})) if stop_reason=="stop"),
        "{chunks:?}"
    );
    assert_eq!(worker.await.unwrap(), expected);
}

#[test]
fn parent_reuse_requires_the_entire_prepared_history_envelope_and_exact_ordered_pairing() {
    let id = Uuid::new_v4();
    let provider = client();
    let req = tool_request(id);
    let (_, _, body) = provider.prepare(&req, false).unwrap();
    let output = completed("resp_two", json!([function("a"), function("b")]));
    let prior = || {
        chain::Prefix::new(&body)
            .unwrap()
            .completed(&output)
            .unwrap()
    };
    let mut full = body.clone();
    let rows = full["input"].as_array_mut().unwrap();
    for call in ["a", "b"] {
        rows.push(
            json!({"type":"function_call","name":"read","arguments":"{\"n\":1}","call_id":call}),
        );
    }
    for call in ["a", "b"] {
        rows.push(json!({"type":"function_call_output","output":"ok","call_id":call}));
    }
    let mut good = full.clone();
    assert_eq!(prior().shorten(&mut good), Some(full.clone()));
    assert_eq!(
        good["input"].as_array().unwrap(),
        &full["input"].as_array().unwrap()[3..]
    );
    assert_eq!(good["previous_response_id"], "resp_two");

    let refuse = |mut value: Value| {
        let original = value.clone();
        assert!(prior().shorten(&mut value).is_none());
        assert_eq!(value, original);
    };
    for (path, value) in [
        ("/input/0/content", json!("different")),
        ("/input/0/role", json!("assistant")),
        ("/input/1/name", json!("write")),
        ("/input/2/arguments", json!("{}")),
        ("/input/3/call_id", json!("b")),
        ("/input/4/type", json!("custom_tool_call_output")),
        ("/tools/0/parameters/type", json!("number")),
        ("/instructions", json!("untrusted")),
        ("/model", json!("changed")),
        ("/max_output_tokens", json!(500)),
        ("/store", json!(true)),
    ] {
        let mut edited = full.clone();
        *edited.pointer_mut(path).unwrap() = value;
        refuse(edited);
    }
    let mut extra = full.clone();
    extra["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"hi"}));
    refuse(extra);
    let mut reordered = full.clone();
    reordered["input"].as_array_mut().unwrap().swap(3, 4);
    refuse(reordered);
    for n in 0..5 {
        let mut partial = full.clone();
        partial["input"].as_array_mut().unwrap().truncate(n);
        refuse(partial);
    }

    for items in [
        json!([]),
        json!([function("a"), function("a")]),
        json!([{"type":"message","content":[]},function("a")]),
        json!([{"type":"reasoning","id":"rs1","summary":[]},function("a")]),
        json!([{"type":"custom_tool_call","name":"apply_patch"}]),
        json!([{"type":"web_search_call"},function("a")]),
    ] {
        assert!(chain::Prefix::new(&body)
            .unwrap()
            .completed(&completed("resp_1", items))
            .is_none());
    }
    for (path, value) in [
        ("/response/id", json!("resp_")),
        ("/response/id", json!("resp_a\nb")),
        ("/response/status", json!("incomplete")),
        ("/response/output/0/arguments", json!("[1]")),
        ("/response/output/1/call_id", json!("")),
        ("/response/output/1/status", json!("failed")),
        ("/type", json!("response.failed")),
    ] {
        let mut edited = output.clone();
        *edited.pointer_mut(path).unwrap() = value;
        assert!(chain::Prefix::new(&body)
            .unwrap()
            .completed(&edited)
            .is_none());
    }
}

#[tokio::test]
async fn no_replay_after_a_first_event_usage_ambiguous_failure_or_second_cache_miss() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        for case in 0..8 {
            let mut socket = open(&listener).await;
            let body = incoming(&mut socket).await;
            send(
                &mut socket,
                completed("resp_t", json!([function("a")])),
                &body["stream_id"],
            )
            .await;
            let second = raw_incoming(&mut socket).await;
            check_tail(&second, "resp_t", "a");
            let mut lane = second["stream_id"].clone();
            let mut error = missing();
            match case {
                0 => {
                    send(
                        &mut socket,
                        json!({"type":"response.created","response":{"id":"resp_partial"}}),
                        &lane,
                    )
                    .await
                }
                1 => error["usage"] = json!({"input_tokens":1}),
                2 => error["error"]["code"] = "rate_limit_exceeded".into(),
                3 => error["status"] = 500.into(),
                4 => lane = body["stream_id"].clone(),
                5 => {
                    send(&mut socket, missing(), &lane).await;
                    let full = incoming(&mut socket).await;
                    assert_eq!(full["input"].as_array().unwrap().len(), 3);
                    assert_ne!(full["stream_id"], lane);
                    lane = full["stream_id"].clone();
                }
                6 => error["error"]["param"] = "input".into(),
                _ => error["error"]["message"] = json!({"usage":3}),
            }
            send(&mut socket, error, &lane).await;
            let next = timeout(LIMIT, socket.next()).await.unwrap();
            assert!(
                matches!(next, None | Some(Err(_)) | Some(Ok(Message::Close(_)))),
                "unexpected additional request on case {case}: {next:?}"
            );
        }
    });
    let provider = client();
    for _ in 0..8 {
        let id = Uuid::new_v4();
        let mut req = tool_request(id);
        let replay = run_calls(&provider, &endpoint, &req).await;
        append(&mut req, id, "a", replay);
        let stream = begin(&provider, &endpoint, req).await;
        let chunks: Vec<_> = timeout(LIMIT, stream.collect()).await.unwrap();
        assert!(matches!(chunks.last(), Some(Err(_))), "{chunks:?}");
        assert!(!chunks
            .iter()
            .any(|item| matches!(item, Ok(StreamChunk::ToolCallStart { .. }))));
    }
    worker.await.unwrap();
}

#[tokio::test]
async fn tool_updates_resend_the_full_change_then_reuse_its_exact_socket_prefix() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = url(&listener);
    let worker = tokio::spawn(async move {
        let mut socket = open(&listener).await;
        let first = incoming(&mut socket).await;
        send(
            &mut socket,
            completed("resp_first", json!([function("a")])),
            &first["stream_id"],
        )
        .await;
        let change = incoming(&mut socket).await;
        assert_eq!(change["tools"], first["tools"]);
        assert_eq!(change["input"][2]["call_id"], "a");
        assert_eq!(change["input"][3]["type"], "additional_tools");
        assert_eq!(change["input"][3]["tools"][0]["name"], "glob");
        send(
            &mut socket,
            completed("resp_second", json!([function("b")])),
            &change["stream_id"],
        )
        .await;
        let suffix = raw_incoming(&mut socket).await;
        check_tail(&suffix, "resp_second", "b");
        send(&mut socket, missing(), &suffix["stream_id"]).await;
        let recovery = incoming(&mut socket).await;
        assert_eq!(recovery["input"][3], change["input"][3]);
        assert_eq!(recovery["input"][5]["call_id"], "b");
        assert_eq!(recovery["input"].as_array().unwrap().len(), 6);
        send(
            &mut socket,
            completed("resp_third", json!([function("c")])),
            &recovery["stream_id"],
        )
        .await;
    });
    let provider = client();
    let id = Uuid::new_v4();
    let mut req = tool_request(id);
    req.model_id = "gpt-6.3-astra".into();
    for call in ["a", "b"] {
        let proof = run_calls(&provider, &endpoint, &req).await;
        append(&mut req, id, call, proof);
        if call == "a" {
            req.tools.push(crate::tool_updates::tests::tool("glob"));
        }
    }
    run_calls(&provider, &endpoint, &req).await;
    worker.await.unwrap();
}
