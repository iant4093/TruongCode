use super::*;
use crate::openai_compat::{
    responses_request, CompletionRequest, OpenAiCompatConfig, OpenAiCompatProvider, PrivateHistory,
    Protocol, ProviderError, ResponseState,
};
use opencode_core::Role;
use serde_json::json;
use uuid::Uuid;

const KEY: &str = "private-test-credential";
const MODEL: &str = "gemini-4-neon";
const SIGNATURE: &str = "  opaque+/signature==  ";
const OWNER: Uuid = Uuid::from_u128(90);

fn prompt() -> Message {
    Message {
        id: Uuid::from_u128(1),
        session_id: OWNER,
        role: Role::User,
        parts: vec![MessagePart::text("Inspect the files")],
        created_at: 90,
    }
}

fn client(provider: &str, base_url: &str, key: &str) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: base_url.to_owned(),
        api_key: key.to_owned(),
    })
    .with_provider_id(provider)
}

fn google() -> OpenAiCompatProvider {
    client(
        "google",
        "https://generativelanguage.googleapis.com/v1beta/openai/",
        KEY,
    )
}

fn request(model: &str, messages: Vec<Message>) -> CompletionRequest {
    CompletionRequest {
        model_id: model.to_owned(),
        system_prompt: "Test".into(),
        messages,
        tools: ["read", "list"]
            .map(|name| {
                opencode_core::ToolDefinition::new(
                    name,
                    name,
                    json!({"type":"object","properties":{}}),
                )
            })
            .into(),
        max_tokens: 512,
        temperature: None,
        reasoning_effort: Some(ReasoningEffort::Max),
        prompt_cache_breakpoints: Vec::new(),
    }
}

fn encode(
    client: &OpenAiCompatProvider,
    request: &CompletionRequest,
) -> (Value, Option<PrivateHistory>) {
    let (_, protocol, body) = client.prepare(request, false).unwrap();
    let private = protocol.private_history(&body);
    (body, private)
}

fn delta(value: Value) -> String {
    let frame = json!({"choices":[{"delta":value}]});
    format!("data: {frame}\n\n")
}

fn done(reason: &str) -> String {
    let frame = json!({"choices":[{"finish_reason":reason}],"usage":{"completion_tokens":23}});
    format!("data: {frame}\n\ndata: [DONE]\n\n")
}

// The network is deliberately bypassed. Exercise the production route gate
// and frame decoder with the public endpoint and fragmented in-memory SSE.
async fn decode(frames: String) -> Vec<Result<StreamChunk, ProviderError>> {
    decode_for(frames, vec![prompt()]).await
}

async fn decode_for(
    frames: String,
    history: Vec<Message>,
) -> Vec<Result<StreamChunk, ProviderError>> {
    let client = google();
    let req = request(MODEL, history);
    let (endpoint, protocol, _) = client.prepare(&req, false).unwrap();
    assert_eq!(endpoint, ENDPOINT);
    assert!(matches!(protocol, Protocol::Google(_)));
    let bytes = frames
        .as_bytes()
        .chunks(23)
        .map(|chunk| Ok(chunk.to_vec()))
        .collect::<Vec<_>>();
    let mut state = ResponseState::new(Box::pin(futures::stream::iter(bytes)), KEY.into());
    state.configure(&client, protocol);
    state.tools_requested = !req.tools.is_empty();
    let mut chunks = Vec::new();
    while let Some(result) = state.next_item().await {
        chunks.push(result);
    }
    chunks
}

fn signed_call(signature: Value) -> Value {
    json!({"index":0,"id":"c1","type":"function","function":{"name":"read","arguments":"{}"},
        "extra_content":{"google":{"thought_signature":signature}}})
}

async fn signed_history() -> Vec<Message> {
    let frames = [
        delta(json!({"reasoning_content":"Exam"})),
        delta(json!({"reasoning_content":"ine.","content":"Check"})),
        delta(json!({"content":" files."})),
        delta(json!({"tool_calls":[{
            "index":2, "function":{"arguments":"{\"z\":2,"},
            "extra_content":{"google":{"thought_signature":SIGNATURE,"ignore":"unsafe"},"other":"unsafe"}
        }]})),
        delta(json!({"tool_calls":[
            {"index":2,"id":"c1","type":"function","function":{"name":"read"}},
            {"index":0,"id":"c2","type":"function","function":{"name":"list","arguments":""}},
            {"index":1,"id":"c3","type":"function","function":{"name":"list","arguments":"{}"}}
        ]})),
        delta(json!({"tool_calls":[
            {"index":1,"extra_content":{"google":{"thought_signature":"last-signature"}}},
            {"index":2,"function":{"arguments":"\"a\":1}"},"extra_content":{"google":{"thought_signature":SIGNATURE}}}
        ]})),
        done("tool_calls"),
    ].concat();
    let chunks = decode(frames)
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(!format!("{chunks:?}").contains(SIGNATURE));
    let records: Vec<_> = chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::ProviderReplay(meta) => Some(meta),
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 1);
    let meta = records[0];
    let raw = serde_json::to_string(meta).unwrap();
    for private in [KEY, ENDPOINT, "Examine.", "Check files.", "unsafe"] {
        assert!(!raw.contains(private));
    }
    assert!(
        matches!(chunks.last(), Some(StreamChunk::Done { stop_reason }) if stop_reason=="tool_calls")
    );
    assert!(
        matches!(&chunks[chunks.len()-2], StreamChunk::Usage(usage) if usage.output_tokens==23)
    );
    let assistant = Message::new(
        OWNER,
        Role::Assistant,
        vec![
            MessagePart::reasoning("Examine.", None),
            MessagePart::text("Check files."),
            MessagePart::tool_call("c1", "read", json!({"a":1,"z":2})),
            MessagePart::tool_call("c2", "list", Value::Null),
            MessagePart::tool_call("c3", "list", json!({})),
            MessagePart::ProviderReplay(meta.clone()),
            MessagePart::step_meta(MODEL, 1, 23, 0, 0, 0.0),
        ],
        100,
    );
    assert!(
        !serde_json::to_string(&assistant.public_parts().collect::<Vec<_>>())
            .unwrap()
            .contains(SIGNATURE)
    );
    let mut history = vec![prompt(), assistant];
    for (id, name) in [("c1", "read"), ("c2", "list"), ("c3", "list")] {
        history.push(Message::new(
            OWNER,
            Role::Tool,
            vec![MessagePart::tool_result(id, name, "ok", false, false)],
            101,
        ));
    }
    history
}

#[tokio::test]
async fn google_parallel_calls_restore_only_their_own_signatures_after_reopening_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.json");
    std::fs::write(&path, serde_json::to_vec(&signed_history().await).unwrap()).unwrap();
    let history: Vec<Message> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let req = request(MODEL, history);
    let (body, private) = encode(&google(), &req);
    assert!(matches!(private, Some(PrivateHistory::Google)));
    let assistant = &body["messages"][2];
    assert_eq!(assistant["content"], "Check files.");
    assert!(assistant.get("reasoning_content").is_none());
    let calls = assistant["tool_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0]["id"], "c1");
    assert_eq!(
        calls[0]["extra_content"],
        json!({"google":{"thought_signature":SIGNATURE}})
    );
    assert_eq!(calls[1]["id"], "c2");
    assert!(calls[1].get("extra_content").is_none());
    assert_eq!(calls[1]["function"]["arguments"], "{}");
    assert_eq!(calls[2]["id"], "c3");
    assert_eq!(
        calls[2]["extra_content"],
        json!({"google":{"thought_signature":"last-signature"}})
    );
    assert_eq!(body["messages"][5]["tool_call_id"], "c3");
    assert_eq!(body["reasoning_effort"], "xhigh");
    assert!(body.get("service_tier").is_none());
    assert_eq!(body.to_string().matches(SIGNATURE).count(), 1);
}

#[tokio::test]
async fn google_signatures_stay_with_the_issuing_session_and_preceding_message() {
    let req = request(MODEL, signed_history().await);
    let (body, private) = encode(&google(), &req);
    assert!(matches!(private, Some(PrivateHistory::Google)));
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
        SIGNATURE
    );
    let foreign = Uuid::from_u128(91);
    let mut leaked = Vec::new();
    for change in [
        "fork",
        "nil",
        "mixed",
        "edited",
        "replacement",
        "missing",
        "inserted",
    ] {
        let mut changed = req.clone();
        match change {
            "fork" | "nil" => {
                for row in &mut changed.messages {
                    row.session_id = if change == "fork" {
                        foreign
                    } else {
                        Uuid::nil()
                    };
                }
            }
            "mixed" => changed.messages[3].session_id = foreign,
            "edited" => changed.messages[0].parts[0] = MessagePart::text("A different task"),
            "replacement" => changed.messages[0].id = Uuid::from_u128(42),
            "missing" => {
                changed.messages.remove(0);
            }
            "inserted" => changed
                .messages
                .insert(1, Message::text(OWNER, Role::User, "Again", 91)),
            _ => unreachable!(),
        }
        let (body, private) = encode(&google(), &changed);
        let raw = body.to_string();
        assert!(raw.contains("Check files.") && raw.contains("c1") && raw.contains("ok"));
        assert!(
            !raw.contains(KEY) && !raw.contains("provider_replay") && !raw.contains("Examine.")
        );
        if private.is_some()
            || raw.contains(SIGNATURE)
            || raw.contains("last-signature")
            || raw.contains("thought_signature")
        {
            leaked.push(change);
        }
    }
    assert!(leaked.is_empty(), "replayed signatures after {leaked:?}");
}

#[tokio::test]
async fn google_rechecks_each_signed_round_against_its_own_tool_result() {
    let mut history = signed_history().await;
    let mut call = signed_call(json!("fourth-signature"));
    call["id"] = json!("c4");
    let frames = delta(json!({"tool_calls":[call]})) + &done("tool_calls");
    let chunks = decode_for(frames, history.clone())
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let record = chunks
        .into_iter()
        .find_map(|chunk| match chunk {
            StreamChunk::ProviderReplay(record) => Some(record),
            _ => None,
        })
        .unwrap();
    history.push(Message::new(
        OWNER,
        Role::Assistant,
        vec![
            MessagePart::tool_call("c4", "read", json!({})),
            MessagePart::ProviderReplay(record),
        ],
        102,
    ));
    history.push(Message::new(
        OWNER,
        Role::Tool,
        vec![MessagePart::tool_result("c4", "read", "OK", false, false)],
        103,
    ));
    let mut req = request(MODEL, history);
    for edited in [false, true] {
        if edited {
            req.messages[4].parts[0] =
                MessagePart::tool_result("c3", "list", "revised", false, false);
        }
        let (body, private) = encode(&google(), &req);
        assert!(matches!(private, Some(PrivateHistory::Google)));
        let rows = &body["messages"];
        assert_eq!(
            rows[2]["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            SIGNATURE
        );
        assert_eq!(rows[5]["tool_call_id"], "c3");
        assert_eq!(rows[5]["content"], if edited { "revised" } else { "ok" });
        let next = &rows[6]["tool_calls"][0];
        assert_eq!(next["id"], "c4");
        assert_eq!(rows[7]["tool_call_id"], "c4");
        if edited {
            assert!(next.get("extra_content").is_none());
            assert!(!body.to_string().contains("fourth-signature"));
        } else {
            assert_eq!(
                next["extra_content"]["google"]["thought_signature"],
                "fourth-signature"
            );
        }
    }
}

#[tokio::test]
async fn google_unowned_streams_still_emit_calls_and_usage_without_receipts() {
    let mut other = prompt();
    other.session_id = Uuid::from_u128(91);
    let mut nil = prompt();
    nil.session_id = Uuid::nil();
    let frames = delta(json!({"tool_calls":[signed_call(json!(SIGNATURE))]})) + &done("tool_calls");
    for history in [vec![nil], vec![other, prompt()], vec![]] {
        let chunks = decode_for(frames.clone(), history)
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(chunks.iter().any(
            |chunk| matches!(chunk, StreamChunk::ToolCallStart { call_id, .. } if call_id == "c1")
        ));
        assert!(chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::Usage(usage) if usage.output_tokens == 23)));
        assert!(
            matches!(chunks.last(), Some(StreamChunk::Done { stop_reason }) if stop_reason == "tool_calls")
        );
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::ProviderReplay(_))));
    }
}

#[tokio::test]
async fn google_null_signature_on_an_unsigned_sibling_preserves_only_the_signed_call() {
    for signature in [
        Value::Null,
        json!(""),
        json!(42),
        json!({"value":"untrusted"}),
    ] {
        let sibling = json!({"index":1,"type":"function","id":"c2","function":{"name":"list","arguments":"{}"},
            "extra_content":{"google":{"thought_signature":signature}}});
        let chunks = decode(
            [
                delta(json!({"tool_calls":[signed_call(json!(SIGNATURE))]})),
                delta(json!({"tool_calls":[sibling]})),
                done("tool_calls"),
            ]
            .concat(),
        )
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
        assert_eq!(
            chunks
                .iter()
                .filter(|item| matches!(item, StreamChunk::ToolCallStart { .. }))
                .count(),
            2
        );
        assert!(!format!("{chunks:?}").contains(SIGNATURE));
        let records = chunks
            .iter()
            .filter_map(|item| match item {
                StreamChunk::ProviderReplay(record) => Some(record.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !signature.is_null() {
            assert!(records.is_empty());
            continue;
        }
        assert_eq!(records.len(), 1);
        let mut req = request(
            MODEL,
            vec![
                prompt(),
                Message::new(
                    OWNER,
                    Role::Assistant,
                    vec![
                        MessagePart::tool_call("c1", "read", json!({})),
                        MessagePart::tool_call("c2", "list", json!({})),
                        MessagePart::ProviderReplay(records[0].clone()),
                    ],
                    1,
                ),
                Message::new(
                    OWNER,
                    Role::Tool,
                    vec![
                        MessagePart::tool_result("c1", "read", "ok", false, false),
                        MessagePart::tool_result("c2", "list", "ok", false, false),
                    ],
                    2,
                ),
            ],
        );
        let (body, private) = encode(&google(), &req);
        assert!(matches!(private, Some(PrivateHistory::Google)));
        let calls = &body["messages"][2]["tool_calls"];
        assert_eq!(
            calls[0]["extra_content"]["google"]["thought_signature"],
            SIGNATURE
        );
        assert!(calls[1].get("extra_content").is_none());
        let (body, private) = encode(&client("proxy", ENDPOINT, KEY), &req);
        assert!(private.is_none() && !body.to_string().contains(SIGNATURE));
        req.messages[1].parts[1] = MessagePart::tool_call("c2", "edit", json!({}));
        let (body, private) = encode(&google(), &req);
        assert!(private.is_none() && !body.to_string().contains(SIGNATURE));
    }
}

#[tokio::test]
async fn google_replay_binds_route_credential_model_summary_and_all_calls() {
    let req = request(MODEL, signed_history().await);
    let assert_ordinary = |client: &OpenAiCompatProvider, request: &CompletionRequest| {
        let (body, private) = encode(client, request);
        assert!(private.is_none());
        let raw = body.to_string();
        for secret in [
            KEY,
            SIGNATURE,
            "last-signature",
            "thought_signature",
            "Examine.",
            "provider_replay",
        ] {
            assert!(!raw.contains(secret));
        }
        assert!(raw.contains("c1") && raw.contains("read") && raw.contains("ok"));
    };
    for client in [
        client("google", ENDPOINT, "rotated-key"),
        client("google", ENDPOINT, ""),
        client("proxy", ENDPOINT, KEY),
        client("google", &ENDPOINT.replace(".com/", ".com.evil.test/"), KEY),
        client("google", &ENDPOINT.replace("https:", "http:"), KEY),
        client(
            "google",
            "https://generativelanguage.googleapis.com/v1beta/other",
            KEY,
        ),
        client("google", "https://api.openai.com/v1/responses", KEY),
    ] {
        assert_ordinary(&client, &req);
    }
    let mut other_model = req.clone();
    other_model.model_id = "gemini-4-hydrogen".into();
    assert_ordinary(&google(), &other_model);
    for variant in 0..8 {
        let mut altered = req.clone();
        let parts = &mut altered.messages[1].parts;
        match variant {
            0 => parts[0] = MessagePart::reasoning("Changed.", None),
            1 => parts[1] = MessagePart::text("Changed."),
            2 => parts[2] = MessagePart::tool_call("c1", "read", json!({"a":1,"z":3})),
            3 => parts[3] = MessagePart::tool_call("c2", "edit", Value::Null),
            4 => parts.swap(2, 4),
            5 => parts.push(parts[5].clone()),
            6 => parts[4] = MessagePart::tool_call("c4", "list", json!({})),
            _ => {
                let MessagePart::ProviderReplay(replay) = &mut parts[5] else {
                    panic!("replay")
                };
                replay.data["signatures"]["c1"] = json!("tampered");
            }
        }
        assert_ordinary(&google(), &altered);
    }
}

#[tokio::test]
async fn incomplete_refused_ambiguous_and_untrusted_google_frames_never_create_replay() {
    let first = delta(json!({"tool_calls":[signed_call(json!(SIGNATURE))]}));
    for frames in [
        first.clone(),
        first.clone() + &done("length"),
        first.clone() + &done("content_filter"),
        first.clone() + &delta(json!({"refusal":"No."})) + &done("stop"),
        first.clone()
            + &delta(
                json!({"tool_calls":[{"index":0,"extra_content":{"google":{"thought_signature":"changed"}}}]}),
            )
            + &done("tool_calls"),
        first.clone()
            + &delta(json!({"tool_calls":[{"index":0,"function":{"arguments":"malformed"}}]}))
            + &done("tool_calls"),
        delta(json!({"tool_calls":[signed_call(json!(" "))]})) + &done("tool_calls"),
        delta(json!({"tool_calls":[signed_call(json!(42))]})) + &done("tool_calls"),
        first.clone() + &format!("event: error\ndata: {SIGNATURE}\n\n"),
        first + &format!("data: {}\n\n", json!({"error":{"message":SIGNATURE}})),
    ] {
        let chunks = decode(frames).await;
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, Ok(StreamChunk::ProviderReplay(_)))));
        assert!(!format!("{chunks:?}").contains("opaque+/signature"));
    }
    let echoed = json!({"error":{"code":"invalid_encrypted_content","message": SIGNATURE}});
    let error =
        responses_request::private_error(PrivateHistory::Google, 400, &echoed.to_string(), true);
    assert!(!error.contains(SIGNATURE) && !error.contains("invalid_encrypted_content"));
}

#[test]
fn only_native_google_models_map_efforts_to_supported_levels() {
    for (model, minimal, max) in [
        ("gemini-4-neon", "low", "xhigh"),
        ("gemini-helium", "minimal", "xhigh"),
        ("gemini-4-hydrogen", "low", "xhigh"),
        ("gemini-4-argon", "low", "high"),
        ("gemini-4-carbon", "low", "high"),
        ("gemini-3.8-flash", "low", "high"),
        ("gemini-3.6-flash", "minimal", "high"),
        ("gemini-3.5-flash", "minimal", "high"),
        ("gemini-3.5-flash-lite", "minimal", "high"),
        ("gemini-3.1-flash-lite", "minimal", "high"),
    ] {
        let mut req = request(model, vec![]);
        let client = google();
        for (effort, expected) in [
            (ReasoningEffort::Minimal, minimal),
            (ReasoningEffort::Low, "low"),
            (ReasoningEffort::Medium, "medium"),
            (ReasoningEffort::High, "high"),
            (ReasoningEffort::XHigh, max),
            (ReasoningEffort::Max, max),
        ] {
            req.reasoning_effort = Some(effort);
            assert_eq!(
                encode(&client, &req).0["reasoning_effort"],
                expected,
                "{model}"
            );
        }
        req.reasoning_effort = None;
        assert!(encode(&client, &req).0.get("reasoning_effort").is_none());
    }
    let client = google();
    let custom = request("gemini-4-neon-custom", vec![]);
    assert!(matches!(
        client.protocol(ENDPOINT, &custom.model_id),
        Protocol::Chat
    ));
    assert_eq!(encode(&client, &custom).0["reasoning_effort"], "max");
}
