//! Exercise the exact production host allowlist, request builder and SSE
//! decoder locally. A loopback URL deliberately cannot opt into this wire.
use super::*;
use crate::openai_compat::{
    usage, OpenAiCompatConfig, OpenAiCompatProvider, PrivateHistory, Protocol, ResponseState,
};
use opencode_core::{image::encode_base64, ReasoningEffort, ToolDefinition, ToolResultImage};

const MODEL: &str = "gemini-4-neon";
const CHAT: &str = "https://generativelanguage.googleapis.com/v1beta/openai/";
const KEY: &str = "test-local-key";
const CASSETTE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/cassettes/openai_compat/google_interactions.jsonl"
));

fn provider(id: &str, endpoint: &str, key: &str) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: endpoint.into(),
        api_key: key.into(),
    })
    .with_provider_id(id)
}
fn direct() -> OpenAiCompatProvider {
    provider("google", CHAT, KEY)
}
fn png() -> String {
    encode_base64(b"\x89PNG\r\n\x1a\nsample")
}
fn pdf() -> String {
    encode_base64(b"%PDF-1.7\nsample\n%%EOF")
}
fn request() -> CompletionRequest {
    CompletionRequest {
        model_id: MODEL.into(),
        system_prompt: "Test system".into(),
        messages: vec![Message::new(
            Uuid::new_v4(),
            Role::User,
            vec![
                MessagePart::text("Read both"),
                MessagePart::document("application/pdf", pdf(), Some("/tmp/private.pdf".into())),
                MessagePart::image("image/png", png(), Some("private.png".into())),
            ],
            0,
        )],
        tools: vec![ToolDefinition::new(
            "read",
            "Read a file",
            json!({"type":"object","properties":{"path":{"type":"string"}}}),
        )],
        max_tokens: 257,
        temperature: Some(0.25),
        reasoning_effort: Some(ReasoningEffort::Max),
        prompt_cache_breakpoints: vec![],
    }
}
fn prepare(request: &CompletionRequest) -> Value {
    let (url, protocol, body) = direct().prepare(request, false).unwrap();
    assert_eq!(url, ENDPOINT);
    assert!(matches!(protocol, Protocol::Interactions(_)));
    assert!(matches!(
        protocol.private_history(&body),
        Some(PrivateHistory::Media)
    ));
    body
}

#[test]
fn direct_document_request_sends_inline_parts_only_and_sensitive_header() {
    let req = request();
    let body = prepare(&req);
    assert_eq!(
        body,
        json!({
            "model":MODEL,"store":false,"stream":true,"system_instruction":"Test system",
            "input":[{"type":"user_input","content":[
                {"type":"text","text":"Read both"},
                {"type":"document","mime_type":"application/pdf","data":pdf()},
                {"type":"image","mime_type":"image/png","data":png()},
            ]}],
            "tools":[{"type":"function","name":"read","description":"Read a file","parameters":req.tools[0].parameters}],
            "generation_config":{"max_output_tokens":257,"temperature":0.25,"thinking_level":"xhigh","thinking_summaries":"auto"}
        })
    );
    let http = reqwest::Client::new();
    let post = direct()
        .build_post(&http, ENDPOINT, &body)
        .unwrap()
        .build()
        .unwrap();
    assert_eq!(post.url().as_str(), ENDPOINT);
    assert_eq!(post.headers()["x-goog-api-key"], KEY);
    assert!(post.headers()["x-goog-api-key"].is_sensitive());
    assert!(!post.headers().contains_key("authorization"));
    assert!(!format!("{post:?}").contains(KEY));
    assert!(provider("google", CHAT, "invalid\ncredential")
        .build_post(&http, ENDPOINT, &body)
        .is_err());
    let chat = direct()
        .build_post(&http, google::ENDPOINT, &body)
        .unwrap()
        .build()
        .unwrap();
    assert!(!chat.headers().contains_key("x-goog-api-key"));
    assert_eq!(chat.headers()["authorization"], format!("Bearer {KEY}"));
    assert!(direct().prepare(&req, true).is_err());
}

#[test]
fn native_route_respects_exact_provider_model_host_and_existing_chat_traffic() {
    let mut req = request();
    for (id, endpoint, key) in [
        ("alias", CHAT, KEY),
        ("google", "https://example.invalid/v1beta/openai/", KEY),
        (
            "google",
            "https://generativelanguage.googleapis.com.invalid/v1beta/openai/",
            KEY,
        ),
        ("google", CHAT, ""),
    ] {
        let (url, protocol, body) = provider(id, endpoint, key).prepare(&req, false).unwrap();
        assert!(url.ends_with("/chat/completions"));
        assert!(matches!(protocol, Protocol::Chat));
        assert!(body.get("input").is_none());
    }
    let explicit = provider("google", &format!("{ENDPOINT}/"), KEY);
    req.model_id = "gemini-unknown".into();
    assert!(explicit.prepare(&req, false).is_err());
    assert!(matches!(
        direct().prepare(&req, false).unwrap().1,
        Protocol::Chat
    ));
    req.model_id = MODEL.into();
    assert!(provider("google", ENDPOINT, "  ")
        .prepare(&req, false)
        .is_err());
    assert!(provider("alias", ENDPOINT, KEY)
        .prepare(&req, false)
        .is_err());
    req.messages[0].parts.remove(1);
    let (url, protocol, body) = direct().prepare(&req, false).unwrap();
    assert_eq!(url, google::ENDPOINT);
    assert!(matches!(protocol, Protocol::Google(_)));
    assert!(body.get("messages").is_some());
    req.tools.clear();
    req.temperature = None;
    req.reasoning_effort = None;
    let (url, _, body) = explicit.prepare(&req, false).unwrap();
    assert_eq!(url, ENDPOINT);
    assert_eq!(body["store"], false);
    assert_eq!(body["generation_config"], json!({"max_output_tokens":257}));
    assert!(body.get("tools").is_none());
    assert!(usage::direct("google", ENDPOINT));
    assert!(!usage::direct("alias", ENDPOINT));
}

#[test]
fn all_supported_direct_models_use_native_documents_and_enforce_reasoning_limits() {
    let mut req = request();
    for model in [
        "gemini-4-neon",
        "gemini-helium",
        "gemini-4-hydrogen",
        "gemini-4-carbon",
        "gemini-4-argon",
        "gemini-3.8-flash",
        "gemini-3.6-flash",
        "gemini-3.5-flash",
        "gemini-3.5-flash-lite",
        "gemini-3.1-flash-lite",
    ] {
        req.model_id = model.into();
        let expected = if matches!(
            model,
            "gemini-4-neon" | "gemini-helium" | "gemini-4-hydrogen"
        ) {
            "xhigh"
        } else {
            "high"
        };
        assert_eq!(
            prepare(&req)["generation_config"]["thinking_level"],
            expected
        );
    }
    req.reasoning_effort = Some(ReasoningEffort::Minimal);
    assert_eq!(
        prepare(&req)["generation_config"]["thinking_level"],
        "minimal"
    );
    req.model_id = MODEL.into();
    assert_eq!(prepare(&req)["generation_config"]["thinking_level"], "low");
    req.reasoning_effort = Some(ReasoningEffort::Persistent);
    assert!(direct().prepare(&req, false).is_err());
}

#[test]
fn malformed_media_and_role_or_result_mismatches_abort_before_building_a_post() {
    for bad in [
        MessagePart::document("application/pdf", "private-value", None),
        MessagePart::document("image/jpeg", pdf(), None),
        MessagePart::image("image/jpeg", png(), None),
        MessagePart::tool_result("missing", "read", "private-value", false, false),
        MessagePart::tool_call("id", "read", json!({})),
    ] {
        let mut req = request();
        req.messages[0].parts.push(bad);
        let err = direct().prepare(&req, false).err().unwrap();
        assert!(matches!(err, ProviderError::Unsupported { .. }));
        assert!(!err.to_string().contains("private-value"));
    }
    for role in [Role::Assistant, Role::System, Role::Tool] {
        let mut req = request();
        req.messages[0].role = role;
        assert!(direct().prepare(&req, false).is_err());
    }
    let mut req = request();
    let owner = req.messages[0].session_id;
    req.messages.push(Message::new(
        owner,
        Role::Assistant,
        vec![MessagePart::tool_call("id", "read", json!({}))],
        1,
    ));
    assert!(direct().prepare(&req, false).is_err());
    for (id, name) in [("wrong", "read"), ("id", "other")] {
        let mut req = req.clone();
        req.messages.push(Message::new(
            owner,
            Role::Tool,
            vec![MessagePart::tool_result(id, name, "ok", false, false)],
            2,
        ));
        assert!(direct().prepare(&req, false).is_err());
    }
}

fn frames() -> Vec<String> {
    let turn: Value = serde_json::from_str(CASSETTE).unwrap();
    assert_eq!(turn["status"], 200);
    serde_json::from_value(turn["sse_frames"].clone()).unwrap()
}
fn wire(events: impl IntoIterator<Item = Value>) -> String {
    events
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

async fn decode(req: &CompletionRequest, body: &str) -> Vec<Result<StreamChunk, ProviderError>> {
    let provider = direct();
    let (_, protocol, _) = provider.prepare(req, false).unwrap();
    assert!(matches!(protocol, Protocol::Interactions(_)));
    let chunks = body
        .as_bytes()
        .chunks(17)
        .map(|bytes| Ok(bytes.to_vec()))
        .collect::<Vec<_>>();
    let mut state = ResponseState::new(Box::pin(futures::stream::iter(chunks)), KEY.into());
    state.configure(&provider, protocol);
    let mut events = Vec::new();
    while let Some(event) = state.next_item().await {
        events.push(event);
    }
    events
}

fn results(req: &mut CompletionRequest, record: ProviderReplay) {
    let owner = req.messages[0].session_id;
    req.messages.push(Message::new(
        owner,
        Role::Assistant,
        vec![
            MessagePart::reasoning("Read diagrams", None),
            MessagePart::text("See 図面 📑"),
            MessagePart::tool_call("right", "read", json!({"lines":[7,11],"path":"b.txt"})),
            MessagePart::tool_call("left", "read", json!({"path":"a.txt"})),
            MessagePart::ProviderReplay(record),
        ],
        1,
    ));
    req.messages.push(Message::new(
        owner,
        Role::Tool,
        vec![
            MessagePart::tool_result_with_images(
                "right",
                "read",
                "screenshot",
                false,
                false,
                vec![ToolResultImage::new(
                    "image/png",
                    png(),
                    Some("sensitive-name".into()),
                )],
            ),
            MessagePart::tool_result("left", "read", "missing", true, false),
        ],
        2,
    ));
}

#[tokio::test]
async fn signed_parallel_calls_use_step_order_and_stateless_local_replay() {
    let mut req = request();
    let chunks = decode(&req, &frames().concat())
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let [StreamChunk::Usage(initial), StreamChunk::ReasoningDelta(a), StreamChunk::ReasoningDelta(b), StreamChunk::TextDelta(c), StreamChunk::TextDelta(d), StreamChunk::Usage(usage), StreamChunk::ToolCallStart {
        call_id: first,
        name,
    }, StreamChunk::ToolCallArgsDelta {
        call_id: first_id,
        delta: one,
    }, StreamChunk::ToolCallStart {
        call_id: second, ..
    }, StreamChunk::ToolCallArgsDelta {
        call_id: second_id,
        delta: two,
    }, StreamChunk::ProviderReplay(record), StreamChunk::Done { stop_reason }] = chunks.as_slice()
    else {
        panic!("unexpected sequence {chunks:?}");
    };
    assert_eq!(initial.input_tokens, 343);
    assert_eq!(format!("{a}{b}"), "Read diagrams");
    assert_eq!(format!("{c}{d}"), "See 図面 📑");
    assert_eq!(
        *usage,
        TokenUsage {
            input_tokens: 343,
            output_tokens: 84,
            cache_read_tokens: 21,
            cache_write_tokens: 0
        }
    );
    assert_eq!(first, "right");
    assert_eq!(first_id, first);
    assert_eq!(name, "read");
    assert_eq!(second, "left");
    assert_eq!(second_id, second);
    assert_eq!(
        serde_json::from_str::<Value>(one).unwrap(),
        json!({"lines":[7,11],"path":"b.txt"})
    );
    assert_eq!(
        serde_json::from_str::<Value>(two).unwrap(),
        json!({"path":"a.txt"})
    );
    assert_eq!(stop_reason, "tool_calls");
    let data = record.data.to_string();
    for private in [
        "Read diagrams",
        "図面",
        "a.txt",
        "right",
        "wire-only-123",
        KEY,
    ] {
        assert!(!data.contains(private));
    }
    assert!(!format!("{record:?}").contains("opaque"));
    results(&mut req, record.clone());
    let body = prepare(&req);
    let input = &body["input"];
    assert_eq!(
        input[1],
        json!({"type":"thought","signature":"opaque-thought+/==","summary":[{"type":"text","text":"Read diagrams"}]})
    );
    assert_eq!(
        input[2],
        json!({"type":"model_output","content":[{"type":"text","text":"See 図面 📑"}]})
    );
    assert_eq!(
        input[3],
        json!({"type":"function_call","signature":"opaque-call+/==","id":"right","name":"read","arguments":{"path":"b.txt","lines":[7,11]}})
    );
    assert_eq!(
        input[4],
        json!({"type":"function_call","id":"left","name":"read","arguments":{"path":"a.txt"}})
    );
    assert_eq!(
        input[5],
        json!({"type":"function_result","call_id":"right","name":"read","result":[{"type":"text","text":"screenshot"},{"type":"image","mime_type":"image/png","data":png()}]})
    );
    assert_eq!(
        input[6],
        json!({"type":"function_result","call_id":"left","name":"read","result":"missing","is_error":true})
    );
    for leak in [
        "wire-only-123",
        "previous_interaction_id",
        "sensitive-name",
        "private.pdf",
        "provider_replay",
    ] {
        assert!(!body.to_string().contains(leak));
    }
}

#[tokio::test]
async fn edits_forks_foreign_replay_and_changed_credentials_drop_every_opaque_field() {
    let mut req = request();
    let record = decode(&req, &frames().concat())
        .await
        .into_iter()
        .find_map(|chunk| match chunk.unwrap() {
            StreamChunk::ProviderReplay(record) => Some(record),
            _ => None,
        })
        .unwrap();
    results(&mut req, record.clone());
    assert!(prepare(&req).to_string().contains("opaque-call"));
    for i in 0..9 {
        let mut req = req.clone();
        let client = if i == 8 {
            provider("google", CHAT, "different")
        } else {
            direct()
        };
        match i {
            0 => req.messages[1].parts[0] = MessagePart::reasoning("untrusted summary", None),
            1 => req.messages[1].parts[1] = MessagePart::text("edited"),
            2 => {
                req.messages[1].parts[2] =
                    MessagePart::tool_call("right", "read", json!({"path":"changed"}))
            }
            3 => req.messages[1].parts.swap(2, 3),
            4 => req.messages[1]
                .parts
                .push(MessagePart::ProviderReplay(record.clone())),
            5 => {
                let mut forged = record.clone();
                forged.data["marks"][0]["Thought"]["signature"] = json!("injected");
                req.messages[1].parts[4] = MessagePart::ProviderReplay(forged);
            }
            6 => {
                let owner = Uuid::new_v4();
                for message in &mut req.messages {
                    message.session_id = owner;
                }
            }
            7 => req.model_id = "gemini-helium".into(),
            _ => {}
        }
        let body = client.prepare(&req, false).unwrap().2.to_string();
        for leak in [
            "signature",
            "opaque",
            "injected",
            "Read diagrams",
            "untrusted summary",
        ] {
            assert!(!body.contains(leak), "case {i}, {leak}");
        }
        assert!(body.contains("function_call"));
        if i == 2 {
            assert!(body.contains("changed"));
        }
    }
    // Other protocols never receive the record on an ordinary history replay.
    let custom = provider("compat", "https://example.invalid/v1", KEY);
    let body = custom.prepare(&req, false).unwrap().2.to_string();
    assert!(!body.contains("opaque"));
}

fn no_execution(events: &[Result<StreamChunk, ProviderError>]) {
    assert!(events.iter().all(|event| !matches!(
        event,
        Ok(StreamChunk::ToolCallStart { .. }
            | StreamChunk::ToolCallArgsDelta { .. }
            | StreamChunk::ProviderReplay(_))
    )));
}
fn assert_failed(events: &[Result<StreamChunk, ProviderError>]) {
    no_execution(events);
    assert!(events.last().is_some_and(Result::is_err), "{events:?}");
    assert!(!events
        .iter()
        .any(|event| matches!(event, Ok(StreamChunk::Done { .. }))));
    for private in [
        "private-marker",
        KEY,
        "opaque-thought",
        "opaque-call",
        "wire-only-123",
        "b.txt",
    ] {
        assert!(!format!("{events:?}").contains(private));
    }
}

#[tokio::test]
async fn no_partial_failed_or_mismatched_terminal_can_release_any_call() {
    let req = request();
    let mut base = frames();
    let final_event = base.pop().unwrap();
    let prefix = base.concat();
    for tail in [
        "", "data: [DONE]\n\n","data: {private-marker","data: private-marker\n\n",
        "event: error\ndata: private-marker\n\n",
        "event: step.stop\ndata: {\"event_type\":\"interaction.completed\",\"interaction\":{\"status\":\"completed\"}}\n\n",
    ] {
        assert_failed(&decode(&req,&format!("{prefix}{tail}")).await);
    }
    for bad in [
        json!({"event_type":"interaction.completed","interaction":{"status":"failed","errors":[{"message":"private-marker"}]}}),
        json!({"event_type":"interaction.completed","interaction":{"status":"completed","id":"other"}}),
        json!({"event_type":"interaction.completed","interaction":{"status":"cancelled"}}),
        json!({"event_type":"interaction.completed","interaction":{"status":"completed","errors":[{"code":"private-marker"}]}}),
        json!({"event_type":"interaction.completed","interaction":{"status":"requires_continuation","continuation_token":"private-marker"}}),
        json!({"event_type":"interaction.completed","interaction":{"status":"made_up"}}),
        json!({"event_type":"interaction.status_update","interaction_id":"different","status":"in_progress"}),
        json!({"event_type":"interaction.status_update","status":"failed"}),
        json!({"event_type":"step.stop","index":2}),
        json!({"event_type":"step.delta","index":2,"delta":{"type":"arguments_delta","arguments":"private-marker"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"thought"}}),
        json!({"event_type":"step.start","index":7,"step":{"type":"private-marker"}}),
        json!({"event_type":"interaction.created","interaction":{"id":"wire-only-123"}}),
        json!({"event_type":"error","error":{"message":"private-marker"}}),
    ] {
        let body = format!("{prefix}{}{final_event}", wire([bad]));
        assert_failed(&decode(&req, &body).await);
    }
    let error = wire([
        json!({"event_type":"error","error":{"message":"private-marker","usage":{"total_output_tokens":121}}}),
    ]);
    let failed = decode(&req, &format!("{prefix}{error}")).await;
    assert_failed(&failed);
    assert!(failed.iter().any(|v| matches!(
        v,
        Ok(StreamChunk::Usage(TokenUsage {
            output_tokens: 121,
            input_tokens: 343,
            cache_read_tokens: 21,
            ..
        }))
    )));
    let truncated = wire([
        json!({"event_type":"interaction.completed","interaction":{"status":"incomplete","usage":{"total_thought_tokens":98}}}),
    ]);
    let events = decode(&req, &format!("{prefix}{truncated}")).await;
    no_execution(&events);
    assert_eq!(
        events.last().unwrap().as_ref().unwrap(),
        &StreamChunk::Done {
            stop_reason: "length".into()
        }
    );
}

#[tokio::test]
async fn reject_unsupported_steps_incomplete_arguments_and_duplicate_identity() {
    let req = request();
    let start = json!({"event_type":"step.start","index":1,"step":{"type":"function_call","id":"same","name":"read","arguments":{}}});
    let stop = json!({"event_type":"step.stop","index":1});
    let finish =
        json!({"event_type":"interaction.completed","interaction":{"status":"requires_action"}});
    let delta = |value: &str| json!({"event_type":"step.delta","index":1,"delta":{"type":"arguments_delta","arguments":value}});
    let signature = |value: &str| json!({"event_type":"step.delta","index":1,"delta":{"type":"thought_signature","signature":value}});
    let mut second = start.clone();
    second["index"] = json!(2);
    let mut second_stop = stop.clone();
    second_stop["index"] = json!(2);
    for mut parts in [
        vec![],
        vec![start.clone()],
        vec![start.clone(), stop.clone(), second, second_stop],
        vec![delta("{}")],
        vec![start.clone(), delta("{"), stop.clone()],
        vec![start.clone(), delta("[]"), stop.clone()],
        vec![
            start.clone(),
            signature("one"),
            signature("two"),
            stop.clone(),
        ],
        vec![
            start.clone(),
            signature("skip_thought_signature_validator"),
            stop.clone(),
        ],
        vec![
            start.clone(),
            json!({"event_type":"step.delta","index":1,"delta":{"type":"text","text":"private-marker"}}),
            stop.clone(),
        ],
        vec![
            json!({"event_type":"step.start","index":1,"step":{"type":"function_call","name":"read"}}),
            stop.clone(),
        ],
        vec![
            json!({"event_type":"step.start","index":1,"step":{"type":"function_call","name":"read","id":"same","arguments":{"path":"a"}}}),
            delta("{}"),
            stop.clone(),
        ],
        vec![
            json!({"event_type":"step.start","index":1,"step":{"type":"function_call","name":"read","id":"same","arguments":"private-marker"}}),
            stop.clone(),
        ],
        vec![
            json!({"event_type":"step.start","index":1,"step":{"type":"model_output","content":[{"type":"image","data":"private-marker"}]}}),
            stop.clone(),
        ],
    ] {
        parts.push(finish.clone());
        assert_failed(&decode(&req, &wire(parts)).await);
    }
    let accepted = decode(&req, &wire([start, stop, finish])).await;
    assert_eq!(
        accepted,
        vec![
            Ok(StreamChunk::ToolCallStart {
                call_id: "same".into(),
                name: "read".into()
            }),
            Ok(StreamChunk::ToolCallArgsDelta {
                call_id: "same".into(),
                delta: "{}".into()
            }),
            Ok(StreamChunk::Done {
                stop_reason: "tool_calls".into()
            })
        ]
    );
}

#[tokio::test]
async fn invisible_thought_retains_its_own_step_and_eof_flushes_exactly_once() {
    let mut req = request();
    let body = wire([
        json!({"event_type":"interaction.created","interaction":{"status":"in_progress"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":"opaque"}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"step.start","index":1,"step":{"type":"model_output"}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"text","text":"hello"}}),
        json!({"event_type":"unknown.metadata","data":"private-marker"}),
        json!({"event_type":"step.stop","index":1}),
        json!({"event_type":"interaction.completed","interaction":{"status":"completed"}}),
    ]);
    let events = decode(&req, body.trim_end()).await;
    let [Ok(StreamChunk::TextDelta(text)), Ok(StreamChunk::ProviderReplay(record)), Ok(StreamChunk::Done { stop_reason })] =
        events.as_slice()
    else {
        panic!("{events:?}");
    };
    assert_eq!(text, "hello");
    assert_eq!(stop_reason, "stop");
    let owner = req.messages[0].session_id;
    req.messages.push(Message::new(
        owner,
        Role::Assistant,
        vec![
            MessagePart::text(text),
            MessagePart::ProviderReplay(record.clone()),
        ],
        1,
    ));
    req.messages
        .push(Message::text(owner, Role::User, "next", 2));
    let body = prepare(&req);
    assert_eq!(
        body["input"][1],
        json!({"type":"thought","signature":"opaque"})
    );
    assert_eq!(body["input"][2]["content"][0]["text"], "hello");
    assert_eq!(body["input"][3]["content"][0]["text"], "next");
}

#[test]
fn rejects_oversized_events_and_exhausted_stream_budget_without_echoing_payloads() {
    let req = request();
    let provider = direct();
    let mut state = ResponseState::new(Box::pin(futures::stream::empty()), KEY.into());
    state.configure(&provider, provider.prepare(&req, false).unwrap().1);
    assert!(state.check_patch_event_size(MAX_EVENT).is_ok());
    assert!(state.check_patch_event_size(MAX_EVENT + 1).is_err());
    let mut decoder = Decoder::new(Scope::new("google", KEY, &req).unwrap());
    let mut queue = std::collections::VecDeque::new();
    let value = json!({"event_type":"metadata","text":"x".repeat(MAX_EVENT-65)}).to_string();
    assert!(value.len() < MAX_EVENT);
    for _ in 0..4 {
        assert!(!decoder.event("", &value, &mut queue).unwrap());
    }
    assert!(decoder.event("", &value, &mut queue).is_err());
    assert!(queue.is_empty());
}
