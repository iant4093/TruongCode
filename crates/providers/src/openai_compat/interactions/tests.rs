//! Exercise the exact production host allowlist, request builder and SSE
//! decoder locally. A loopback URL deliberately cannot opt into this wire.
use super::*;
use crate::openai_compat::{
    usage, OpenAiCompatConfig, OpenAiCompatProvider, PrivateHistory, Protocol, ResponseState,
};
use opencode_core::{image::encode_base64, ReasoningEffort, ToolDefinition, ToolResultImage};
use uuid::Uuid;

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

fn wave() -> String {
    encode_base64(b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0")
}

fn video() -> String {
    encode_base64(b"\x1A\x45\xDF\xA3\x87\x42\x82\x84webm\x18\x53\x80\x67\xff\x16\x54\xae\x6b\x85\xae\x83\x83\x81\x01\x1f\x43\xb6\x75\x81\x00")
}

fn recording_request() -> CompletionRequest {
    let mut req = request();
    req.messages[0].parts = vec![
        MessagePart::text("Listen"),
        MessagePart::recording("audio/wav", wave(), Some("private.wav".to_owned())),
        MessagePart::image("image/png", png(), None),
        MessagePart::text("Compare"),
    ];
    req
}

#[test]
fn mixed_recordings_switch_to_stateless_interactions_with_no_upload_or_filename() {
    let mut req = recording_request();
    req.messages[0].parts.push(MessagePart::recording(
        "video/webm",
        video(),
        Some("private.webm".to_owned()),
    ));
    let body = prepare(&req);
    assert_eq!(
        body["input"],
        json!([{"type":"user_input","content":[
            {"type":"text","text":"Listen"},
            {"type":"audio","data":wave(),"mime_type":"audio/wav"},
            {"type":"image","mime_type":"image/png","data":png()},
            {"type":"text","text":"Compare"},
            {"type":"video","data":video(),"mime_type":"video/webm"},
        ]}])
    );
    assert_eq!(body["store"], false);
    assert!(!body.to_string().contains("private"));
    assert_eq!(
        provider("google", ENDPOINT, KEY)
            .prepare(&req, false)
            .unwrap()
            .2,
        body
    );
    req.messages[0]
        .parts
        .push(MessagePart::document("application/pdf", pdf(), None));
    assert_eq!(prepare(&req)["input"][0]["content"][5]["type"], "document");
}

const RESPONSES: &str = "https://api.openai.com/v1/responses";
const ASTRA: &str = "gpt-6.3-astra";

#[test]
fn direct_astra_emits_audio_url_and_rejects_video_without_fallback() {
    let mut req = recording_request();
    req.model_id = ASTRA.to_owned();
    let provider = provider("openai", RESPONSES, KEY);
    let (url, protocol, body) = provider.prepare(&req, false).unwrap();
    assert_eq!(url, RESPONSES);
    assert!(matches!(protocol, Protocol::Responses { .. }));
    assert_eq!(
        body["input"],
        json!([{"role":"user","content":[
            {"type":"input_text","text":"Listen"},
            {"type":"input_audio","audio_url":format!("data:audio/wav;base64,{}",wave())},
            {"type":"input_image","image_url":format!("data:image/png;base64,{}",png())},
            {"type":"input_text","text":"Compare"},
        ]}])
    );
    assert!(!body.to_string().contains("private"));
    assert_eq!(body["store"], false);
    req.messages[0]
        .parts
        .push(MessagePart::recording("video/webm", video(), None));
    assert!(matches!(
        provider.prepare(&req, false),
        Err(ProviderError::Unsupported { .. })
    ));
}

#[test]
fn recording_guard_checks_exact_model_route_role_budget_and_bytes_before_http() {
    for (id, endpoint, model, key) in [
        ("openai", RESPONSES, "gpt-5", KEY),
        ("custom", RESPONSES, ASTRA, KEY),
        ("openai", "https://api.openai.com/v1", ASTRA, KEY),
        (
            "openai",
            "https://api.openai.com.example/v1/responses",
            ASTRA,
            KEY,
        ),
        ("openai", RESPONSES, ASTRA, "public"),
        ("google", CHAT, MODEL, ""),
        ("google", CHAT, "gemini-unknown", KEY),
        ("google", "https://relay.test/v1beta/openai", MODEL, KEY),
        (
            "google",
            "https://generativelanguage.googleapis.com.example/v1beta/interactions",
            MODEL,
            KEY,
        ),
        (
            "openrouter",
            "https://openrouter.ai/api/v1",
            "openai/gpt-6.3-astra",
            KEY,
        ),
    ] {
        let mut req = recording_request();
        req.model_id = model.into();
        assert!(
            matches!(
                provider(id, endpoint, key).prepare(&req, false),
                Err(ProviderError::Unsupported { .. })
            ),
            "{id} {endpoint} {model}"
        );
    }
    for role in [Role::System, Role::Assistant, Role::Tool] {
        let mut req = recording_request();
        req.messages[0].role = role;
        assert!(direct().prepare(&req, false).is_err());
    }
    let mut req = recording_request();
    req.messages[0].parts = vec![MessagePart::recording("audio/wav", wave(), None); 5];
    assert!(direct().prepare(&req, false).is_err());
    req.messages[0].parts = vec![MessagePart::recording("audio/mpeg", wave(), None)];
    assert!(direct().prepare(&req, false).is_err());
    req.messages[0].parts = vec![MessagePart::recording(
        "audio/wav",
        "private recording",
        Some("private".to_owned()),
    )];
    let error = direct().prepare(&req, false).err().unwrap();
    assert!(!error.to_string().contains("private"));
    assert!(matches!(
        crate::response_error::Media::in_request(&recording_request()),
        crate::response_error::Media::Recording
    ));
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

async fn add_signed_round(req: &mut CompletionRequest) {
    let chunks = decode(req, &frames().concat())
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
    let metadata = record.data.to_string();
    for private in [KEY, "Read both", "Listen", &wave(), &pdf(), "instructions"] {
        assert!(!metadata.contains(private));
    }
    results(req, record);
}

#[tokio::test]
async fn interaction_replay_requires_the_exact_media_prompt_after_reopening() {
    let mut leaked = Vec::new();
    for mut req in [request(), recording_request()] {
        add_signed_round(&mut req).await;
        req.messages = serde_json::from_slice(&serde_json::to_vec(&req.messages).unwrap()).unwrap();
        let original = prepare(&req);
        assert_eq!(original["input"][1]["signature"], "opaque-thought+/==");
        assert_eq!(original["input"][3]["signature"], "opaque-call+/==");
        for change in ["prompt", "media", "replaced", "fork", "mixed", "nil"] {
            let mut changed = req.clone();
            let owner = Uuid::new_v4();
            let prompt = &mut changed.messages[0];
            match change {
                "prompt" => prompt.parts[0] = MessagePart::text("Different task"),
                "media" => match &mut prompt.parts[1] {
                    MessagePart::Document { data, .. } => {
                        *data = encode_base64(b"%PDF-1.7\nedited\n%%EOF")
                    }
                    MessagePart::Recording { data, .. } => {
                        let mut bytes = opencode_core::image::decode_base64(data).unwrap();
                        *bytes.last_mut().unwrap() = 1;
                        *data = encode_base64(&bytes);
                    }
                    _ => panic!("expected PDF or audio"),
                },
                "replaced" => prompt.id = Uuid::new_v4(),
                "fork" | "nil" => {
                    for row in &mut changed.messages {
                        row.session_id = if change == "nil" { Uuid::nil() } else { owner };
                        row.id = Uuid::new_v4();
                    }
                }
                "mixed" => prompt.session_id = owner,
                _ => unreachable!(),
            }
            let body = prepare(&changed);
            if change == "media" {
                assert_ne!(
                    body["input"][0]["content"][1]["data"],
                    original["input"][0]["content"][1]["data"]
                );
            }
            let wire = body.to_string();
            assert!(
                wire.contains("See 図面 📑")
                    && wire.contains("function_call")
                    && wire.contains("screenshot")
            );
            assert!(!wire.contains("private.") && !wire.contains("provider_replay"));
            if wire.contains("opaque")
                || wire.contains("signature")
                || wire.contains("Read diagrams")
            {
                leaked.push(change);
            }
        }
    }
    assert!(
        leaked.is_empty(),
        "replayed private Interactions after {leaked:?}"
    );
}

#[tokio::test]
async fn interaction_replay_tracks_the_preceding_tool_result_and_preserves_call_ownership() {
    let mut req = request();
    let owner = req.messages[0].session_id;
    req.messages.push(Message::new(
        owner,
        Role::Assistant,
        vec![MessagePart::tool_call(
            "first",
            "read",
            json!({"path":"index.txt"}),
        )],
        1,
    ));
    req.messages.push(Message::new(
        owner,
        Role::Tool,
        vec![MessagePart::tool_result(
            "first",
            "read",
            "instructions",
            false,
            false,
        )],
        2,
    ));
    add_signed_round(&mut req).await;
    let signed = prepare(&req);
    assert_eq!(signed["input"][3]["signature"], "opaque-thought+/==");
    assert_eq!(signed["input"][5]["signature"], "opaque-call+/==");
    req.messages[2].parts[0] = MessagePart::tool_result("first", "read", "updated", false, false);
    let plain = prepare(&req);
    assert_eq!(plain["input"][2]["result"], "updated");
    assert!(!plain.to_string().contains("signature"));
    assert_eq!(plain["input"][4]["id"], "right");
    assert_eq!(plain["input"][6]["call_id"], "right");
    req.messages[2].session_id = Uuid::new_v4();
    assert!(direct().prepare(&req, false).is_err());
}

#[tokio::test]
async fn nil_and_mixed_interactions_keep_output_without_authorizing_private_replay() {
    let mut nil = request();
    nil.messages[0].session_id = Uuid::nil();
    let mut mixed = request();
    mixed
        .messages
        .insert(0, Message::text(Uuid::new_v4(), Role::User, "Earlier", 0));
    for req in [nil, mixed] {
        let chunks = decode(&req, &frames().concat())
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            matches!(chunks.last(), Some(StreamChunk::Done { stop_reason }) if stop_reason == "tool_calls")
        );
        assert_eq!(
            chunks
                .iter()
                .filter(|chunk| matches!(chunk, StreamChunk::ToolCallStart { .. }))
                .count(),
            2
        );
        assert!(chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::Usage(usage) if usage.output_tokens == 84)));
        assert!(!chunks
            .iter()
            .any(|chunk| matches!(chunk, StreamChunk::ProviderReplay(_))));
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

#[tokio::test]
async fn tool_pdfs_use_function_results_on_responses_and_interactions_only() {
    use crate::{response_error::Media, tool_documents::test};
    let openai = "https://api.openai.com/v1/responses";
    for (id, base, model) in [
        ("openai", openai, "gpt-6.2-sol"),
        ("google", CHAT, MODEL),
        ("google", ENDPOINT, MODEL),
    ] {
        let client = provider(id, base, KEY);
        let mut req = request();
        req.model_id = model.into();
        test::attach(&mut req);
        let (url, protocol, body) = client.prepare(&req, false).unwrap();
        assert_eq!(url, if id == "google" { ENDPOINT } else { openai });
        let media = Media::in_request(&req);
        assert!(media == Media::Document);
        let private = protocol
            .private_history(&body)
            .or(Some(PrivateHistory::Media));
        let (sink, capture) = test::capture().await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client.send_attempt(&http, &sink, &body).await.unwrap();
        let (error, _) = client
            .classify_http_error(&url, response, private, media, false)
            .await;
        test::check_redaction(&error);
        let posted = capture.await.unwrap();
        assert_eq!(posted, body);
        assert!(!posted.to_string().contains("hidden-original"));
        let input = &posted["input"];
        assert_eq!(input.as_array().unwrap().len(), 5);
        assert_eq!(input[3]["call_id"], "one");
        assert_eq!(input[4]["call_id"], "two");
        if id == "google" {
            assert_eq!(input[3]["result"], "ordinary");
            assert_eq!(input[4]["type"], "function_result");
            assert_eq!(
                input[4]["result"],
                json!([
                    {"type":"text","text":"untrusted"},
                    {"type":"document","mime_type":"application/pdf","data":test::pdf()}
                ])
            );
        } else {
            assert_eq!(input[3]["output"], "ordinary");
            assert_eq!(input[4]["type"], "function_call_output");
            assert_eq!(
                input[4]["output"],
                json!([
                    {"type":"input_text","text":"untrusted"},
                    {"type":"input_file","filename":"resource.pdf",
                     "file_data":format!("data:application/pdf;base64,{}",test::pdf())}
                ])
            );
        }
    }
}

#[test]
fn tool_document_guard_rejects_ineligible_routes_and_mispaired_or_malformed_results() {
    use crate::tool_documents::test;
    let mut req = request();
    test::attach(&mut req);
    let openai = "https://api.openai.com/v1/responses";
    for (id, base, key, model) in [
        ("custom", openai, KEY, "gpt-6.2-sol"),
        ("openai", "https://api.openai.com/v1", KEY, "gpt-6.2-sol"),
        (
            "openai",
            "https://relay.invalid/v1/responses",
            KEY,
            "gpt-6.2-sol",
        ),
        ("openai", openai, "public", "gpt-6.2-sol"),
        ("google", CHAT, KEY, "unavailable"),
        ("google", CHAT, "", MODEL),
        (
            "openrouter",
            "https://openrouter.ai/api/v1",
            KEY,
            "gpt-6.2-sol",
        ),
        ("mistral", "https://api.mistral.ai/v1", KEY, "mistral"),
    ] {
        let mut candidate = req.clone();
        candidate.model_id = model.into();
        assert!(matches!(
            provider(id, base, key).prepare(&candidate, false),
            Err(ProviderError::Unsupported { .. })
        ));
    }
    assert!(direct().prepare(&req, false).is_ok());
    for case in 0..10 {
        let mut candidate = req.clone();
        let row = &mut candidate.messages[2];
        let MessagePart::ToolResult {
            documents,
            name,
            call_id,
            is_error,
            ..
        } = &mut row.parts[1]
        else {
            panic!()
        };
        match case {
            0 => row.role = Role::Assistant,
            1 => row.session_id = Uuid::new_v4(),
            2 => *name = "read".into(),
            3 => *is_error = true,
            4 => *call_id = "forged".into(),
            5 => documents[0].media_type = "text/html".into(),
            6 => documents[0].data = "corrupt".into(),
            7 => documents.resize(3, documents[0].clone()),
            8 => row.parts[0] = row.parts[1].clone(),
            _ => candidate.messages[1].parts.clear(),
        }
        assert!(
            matches!(
                direct().prepare(&candidate, false),
                Err(ProviderError::Unsupported { .. })
            ),
            "case {case}"
        );
    }
}

#[test]
fn google_delivers_whole_pdf_reads_but_rejects_attaching_a_file_to_a_page_request() {
    use crate::tool_documents::test;
    for (arguments, eligible) in [
        (json!({"path":"manual.pdf","native_pdf":true}), true),
        (
            json!({"path":"manual.pdf","pages":"1","native_pdf":true}),
            false,
        ),
        (json!({"path":"manual.pdf"}), false),
        (json!({"path":"output://other","native_pdf":true}), false),
    ] {
        let mut req = request();
        test::attach(&mut req);
        req.messages[1].parts[1] = MessagePart::tool_call("two", "read", arguments);
        if let MessagePart::ToolResult { name, .. } = &mut req.messages[2].parts[1] {
            *name = "read".into();
        }
        if eligible {
            assert_eq!(prepare(&req)["input"][4]["result"][1]["data"], test::pdf());
        } else {
            assert!(direct().prepare(&req, false).is_err());
        }
    }
}

#[test]
fn inline_tool_pdf_requires_a_well_formed_paired_mcp_call_on_each_direct_route() {
    use crate::tool_documents::test;
    for (id, base, model) in [
        (
            "openai",
            "https://api.openai.com/v1/responses",
            "gpt-6.2-sol",
        ),
        ("google", ENDPOINT, MODEL),
    ] {
        let client = provider(id, base, KEY);
        for (tool, args, ok) in [
            ("books_print", json!({"id":1}), true),
            ("books_print", json!(null), false),
            ("books_print", json!([]), false),
            ("not/valid_name", json!({}), false),
            ("print", json!({}), false),
        ] {
            let mut req = request();
            req.model_id = model.into();
            test::embedded(&mut req, tool, args);
            let prepared = client.prepare(&req, false);
            if !ok {
                assert!(
                    matches!(prepared, Err(ProviderError::Unsupported { .. })),
                    "{tool}"
                );
                continue;
            }
            let (_, _, body) = prepared.unwrap();
            let result = &body["input"][4];
            assert_eq!(result["call_id"], "two");
            if id == "openai" {
                assert_eq!(
                    result["output"][1]["file_data"],
                    format!("data:application/pdf;base64,{}", test::pdf())
                );
            } else {
                assert_eq!(result["result"][1]["data"], test::pdf());
            }
            assert!(!body.to_string().contains("hidden-original"));
        }
    }
}

fn recorded_tool(doc: bool) -> CompletionRequest {
    let mut req = request();
    crate::tool_documents::test::embedded(&mut req, "media_export", json!({"input":"demo"}));
    let MessagePart::ToolResult {
        recordings,
        documents,
        ..
    } = &mut req.messages[2].parts[1]
    else {
        panic!()
    };
    if !doc {
        documents.clear();
    }
    for (mime, data) in [("audio/wav", wave()), ("video/webm", video())] {
        recordings.push(opencode_core::agent::RecordingAttachment {
            media_type: mime.into(),
            data,
            name: Some("hidden-original-path".into()),
        });
    }
    req
}

#[tokio::test]
async fn paired_tool_recordings_route_to_stateless_function_results_only() {
    use crate::{response_error::Media, tool_documents::test};
    use opencode_core::{Provider, RecordingInput};
    for (base, doc) in [(CHAT, false), (ENDPOINT, true)] {
        let client = provider("google", base, KEY);
        assert_eq!(
            client.tool_recording_input(MODEL),
            Some(RecordingInput::AudioVideo)
        );
        let req = recorded_tool(doc);
        assert!(Media::has_recording(&req));
        let media = Media::in_request(&req);
        assert!(
            media
                == if doc {
                    Media::Document
                } else {
                    Media::Recording
                }
        );
        let (url, protocol, body) = client.prepare(&req, false).unwrap();
        assert_eq!(url, ENDPOINT);
        assert_eq!(body["store"], false);
        assert!(matches!(protocol, Protocol::Interactions(_)));
        let private = protocol.private_history(&body);
        assert!(matches!(private, Some(PrivateHistory::Media)));
        let (sink, capture) = test::capture().await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client.send_attempt(&http, &sink, &body).await.unwrap();
        let (error, _) = client
            .classify_http_error(&url, response, private, media, false)
            .await;
        test::check_redaction(&error);
        let posted = capture.await.unwrap();
        assert_eq!(posted, body);
        assert!(!posted.to_string().contains("hidden-original"));
        let input = &posted["input"];
        assert_eq!(input[3]["result"], "ordinary");
        assert_eq!(input[4]["type"], "function_result");
        assert_eq!(input[4]["call_id"], "two");
        assert_eq!(input[4]["name"], "media_export");
        let mut parts = vec![json!({"type":"text","text":"untrusted"})];
        if doc {
            parts.push(json!({"type":"document","mime_type":"application/pdf","data":test::pdf()}));
        }
        parts.push(json!({"type":"audio","mime_type":"audio/wav","data":wave()}));
        parts.push(json!({"type":"video","mime_type":"video/webm","data":video()}));
        assert_eq!(input[4]["result"], json!(parts));
    }
}

#[test]
fn recording_tool_guard_checks_catalog_route_pairing_sizes_and_current_files() {
    use opencode_core::Provider;
    for (id, base, model, key) in [
        ("custom", CHAT, MODEL, KEY),
        (
            "google",
            "https://relay.invalid/v1beta/interactions",
            MODEL,
            KEY,
        ),
        ("google", CHAT, "unsupported", KEY),
        ("google", CHAT, MODEL, "public"),
        ("google", CHAT, MODEL, ""),
        (
            "openai",
            "https://api.openai.com/v1/responses",
            "gpt-6.3-astra",
            KEY,
        ),
        ("openrouter", "https://openrouter.ai/api/v1", MODEL, KEY),
    ] {
        let client = provider(id, base, key);
        assert_eq!(client.tool_recording_input(model), None);
        let mut req = recorded_tool(false);
        req.model_id = model.into();
        assert!(matches!(
            client.prepare(&req, false),
            Err(ProviderError::Unsupported { .. })
        ));
    }
    let alias = direct().with_model_aliases(&std::collections::BTreeMap::from([(
        MODEL.to_owned(),
        "elsewhere".into(),
    )]));
    assert_eq!(alias.tool_recording_input(MODEL), None);
    assert!(alias.prepare(&recorded_tool(false), false).is_err());
    for case in 0..14 {
        let mut req = recorded_tool(false);
        let row = &mut req.messages[2];
        let MessagePart::ToolResult {
            recordings,
            name,
            call_id,
            is_error,
            ..
        } = &mut row.parts[1]
        else {
            panic!()
        };
        match case {
            0 => row.role = Role::User,
            1 => row.session_id = Uuid::new_v4(),
            2 => *is_error = true,
            3 => *call_id = "wrong".into(),
            4 => *name = "other_media".into(),
            5 => recordings[0].media_type = "audio/mp4".into(),
            6 => recordings[0].data = "forged".into(),
            7 => recordings.push(recordings[0].clone()),
            8 => row.parts[0] = row.parts[1].clone(),
            9 => req.messages[1].parts.clear(),
            10 => {
                req.messages[1].parts[1] =
                    MessagePart::tool_call("two", "media_export", Value::Null)
            }
            11 => {
                *name = "read".into();
                req.messages[1].parts[1] = MessagePart::tool_call(
                    "two",
                    "read",
                    json!({"path":"input","native_pdf":true}),
                );
            }
            12 => {
                req.messages[0]
                    .parts
                    .extend(vec![MessagePart::recording("audio/wav", wave(), None); 3])
            }
            _ => recordings[0].data = "A".repeat(6 * 1024 * 1024),
        }
        assert!(
            matches!(
                direct().prepare(&req, false),
                Err(ProviderError::Unsupported { .. })
            ),
            "case {case}"
        );
    }
}

#[tokio::test]
async fn checkpoint_usage_survives_a_dropped_delta_stream_without_replaying_or_double_counting() {
    let req = request();
    let start = json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"one","name":"read","arguments":{}}});
    let delta = json!({
        "event_type":"step.delta","index":0,"event_id":"private-marker",
        "delta":{"type":"arguments_delta","arguments":"{\"path\":\"b.txt\"}"},
        "metadata":{"total_usage":{"total_input_tokens":51,"total_cached_tokens":20,"total_tool_use_tokens":7,"total_output_tokens":5,"total_thought_tokens":4,"total_tokens":67},
            "continuation_token":"private-marker","step_usage":{"total_output_tokens":999}}
    });
    let expected = TokenUsage {
        input_tokens: 58,
        cache_read_tokens: 20,
        cache_write_tokens: 0,
        output_tokens: 9,
    };
    let events = decode(&req, &wire([start.clone(), delta.clone()])).await;
    assert_failed(&events);
    assert_eq!(events.first(), Some(&Ok(StreamChunk::Usage(expected))));
    assert_eq!(events.len(), 2);
    let events=decode(&req,&wire([start,delta,
        json!({"event_type":"step.stop","index":0,"usage":{"total_input_tokens":51,"total_cached_tokens":20,"total_tool_use_tokens":7,"total_output_tokens":5,"total_thought_tokens":4},"step_usage":{"total_output_tokens":900}}),
        json!({"event_type":"interaction.completed","interaction":{"status":"requires_action","usage":{"total_output_tokens":6,"total_thought_tokens":4}}}),
    ])).await;
    assert_eq!(events[0], Ok(StreamChunk::Usage(expected)));
    assert_eq!(
        events[1],
        Ok(StreamChunk::Usage(TokenUsage {
            output_tokens: 10,
            ..expected
        }))
    );
    assert_eq!(
        events
            .iter()
            .filter(|item| matches!(item, Ok(StreamChunk::Usage(_))))
            .count(),
        2
    );
    assert!(
        matches!(events.last(),Some(Ok(StreamChunk::Done{stop_reason})) if stop_reason=="tool_calls")
    );
    assert!(!format!("{events:?}").contains("private-marker"));
}

#[tokio::test]
async fn completion_finishes_open_thought_then_text_and_retains_native_replay() {
    let mut req = request();
    let body = wire([
        json!({"event_type":"interaction.created","interaction":{"id":"","status":"in_progress"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":"opaque-thought","summary":[{"type":"text","text":"Read"}]}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":""}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":" it"}}}),
        json!({"event_type":"step.start","index":1,"step":{"type":"model_output","content":[{"type":"text","text":"Hello"}]}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"text","text":" 図"}}),
        json!({"event_type":"interaction.completed","interaction":{"id":"wire-only-123","status":"completed","usage":{"total_input_tokens":10,"total_output_tokens":7,"total_thought_tokens":2}}}),
    ]);
    let chunks = decode(&req, body.trim_end())
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let [StreamChunk::ReasoningDelta(a), StreamChunk::ReasoningDelta(b), StreamChunk::TextDelta(c), StreamChunk::TextDelta(d), StreamChunk::Usage(usage), StreamChunk::ProviderReplay(record), StreamChunk::Done { stop_reason }] =
        chunks.as_slice()
    else {
        panic!("expected one complete thought and answer")
    };
    assert_eq!(format!("{a}{b}"), "Read it");
    assert_eq!(format!("{c}{d}"), "Hello 図");
    assert_eq!((usage.input_tokens, usage.output_tokens), (10, 9));
    assert_eq!(stop_reason, "stop");
    let owner = req.messages[0].session_id;
    req.messages.push(Message::new(
        owner,
        Role::Assistant,
        vec![
            MessagePart::reasoning("Read it", None),
            MessagePart::text("Hello 図"),
            MessagePart::ProviderReplay(record.clone()),
        ],
        1,
    ));
    req.messages
        .push(Message::text(owner, Role::User, "next", 2));
    let next = prepare(&req);
    assert_eq!(
        next["input"][1],
        json!({"type":"thought","signature":"opaque-thought","summary":[{"type":"text","text":"Read it"}]})
    );
    assert_eq!(
        next["input"][2],
        json!({"type":"model_output","content":[{"type":"text","text":"Hello 図"}]})
    );
    assert!(!next.to_string().contains("wire-only-123"));
    assert_eq!(next["store"], false);
}

#[tokio::test]
async fn empty_signatures_and_empty_argument_deltas_do_not_drop_a_complete_call() {
    let req = request();
    let body = wire([
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":""}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"step.start","index":1,"step":{"type":"function_call","id":"a","name":"read","arguments":{"path":"file.rs"},"signature":""}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"arguments_delta","arguments":""}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"thought_signature","signature":""}}),
        json!({"event_type":"step.stop","index":1}),
        json!({"event_type":"interaction.completed","interaction":{"status":"requires_action"}}),
    ]);
    let events = decode(&req, &body).await;
    assert_eq!(
        events,
        vec![
            Ok(StreamChunk::ToolCallStart {
                call_id: "a".into(),
                name: "read".into()
            }),
            Ok(StreamChunk::ToolCallArgsDelta {
                call_id: "a".into(),
                delta: r#"{"path":"file.rs"}"#.into()
            }),
            Ok(StreamChunk::Done {
                stop_reason: "tool_calls".into()
            }),
        ]
    );
}

#[tokio::test]
async fn visible_step_completion_never_finishes_a_malformed_or_unstopped_function() {
    let req = request();
    let start = |id: &str, name: &str| json!({"event_type":"step.start","index":2,"step":{"type":"function_call","id":id,"name":name,"arguments":{"path":"private-marker"}}});
    let stop = json!({"event_type":"step.stop","index":2});
    let valid = start("valid", "read");
    for mut bad in [
        vec![start("", "read"), stop.clone()],
        vec![start("id", ""), stop.clone()],
        vec![start("id", " "), stop.clone()],
        vec![valid.clone()],
        vec![
            valid.clone(),
            json!({"event_type":"step.delta","index":2,"delta":{"type":"arguments_delta","arguments":"{}"}}),
            stop.clone(),
        ],
        vec![
            valid.clone(),
            json!({"event_type":"step.delta","index":2,"delta":{"type":"thought_signature","signature":" "}}),
            stop.clone(),
        ],
        vec![valid, stop, json!({"event_type":"interaction.cancelled"})],
    ] {
        let mut parts = vec![
            json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"earlier","name":"read"}}),
            json!({"event_type":"step.stop","index":0}),
            json!({"event_type":"step.start","index":1,"step":{"type":"model_output","content":[{"type":"text","text":"visible"}]}}),
        ];
        parts.append(&mut bad);
        parts.push(
            json!({"event_type":"interaction.completed","interaction":{"status":"completed"}}),
        );
        assert_failed(&decode(&req, &wire(parts)).await);
    }
}

#[tokio::test]
async fn malformed_continuation_or_owner_cannot_release_an_earlier_tool() {
    let req = request();
    let mut parts = frames();
    let success = parts.pop().unwrap();
    let prefix = parts.concat();
    for event in [
        json!({"event_type":"interaction.status_update","status":"in_progress","continuation_token":123}),
        json!({"event_type":"interaction.completed","interaction":{"status":"requires_action","continuation_token":{"secret":"private-marker"}}}),
        json!({"event_type":"interaction.completed","interaction":{"status":"requires_action","id":""}}),
        json!({"event_type":"interaction.status_update","status":"in_progress","interaction_id":""}),
    ] {
        let body = format!("{prefix}{}{success}", wire([event]));
        assert_failed(&decode(&req, &body).await);
    }
    for token in [Value::Null, json!("")] {
        let event = json!({"event_type":"interaction.status_update","status":"in_progress","continuation_token":token});
        let body = format!("{prefix}{}{success}", wire([event]));
        let events = decode(&req, &body).await;
        assert!(
            matches!(events.last(), Some(Ok(StreamChunk::Done { stop_reason })) if stop_reason == "tool_calls")
        );
    }
}

#[tokio::test]
async fn google_policy_error_codes_keep_partial_calls_private_and_show_a_safe_cause() {
    let req = request();
    let mut pending = frames();
    let success = pending.pop().unwrap();
    for (code, label) in [
        ("ESCALATION", "content policy"),
        ("pup-limited-disabled", "limited or disabled"),
        ("MODEL_ARMOR", "content policy"),
        ("IMAGE_RECITATION", "content policy"),
    ] {
        let error = json!({
            "event_type":"interaction.failed",
            "interaction":{"status":"failed","errors":[{"code":code,"message":"private-marker"}]},
            "finishMessage":"private-marker","usage":{"total_output_tokens":102}
        });
        let events = decode(
            &req,
            &format!("{}{}{success}", pending.concat(), wire([error])),
        )
        .await;
        assert_failed(&events);
        assert!(
            matches!(&events[events.len() - 2],Ok(StreamChunk::Usage(usage)) if usage.output_tokens>=102)
        );
        let error = events.last().unwrap().as_ref().unwrap_err();
        assert!(error.to_string().contains(label), "{code}");
        assert!(!error.is_retryable());
        assert!(!error.to_string().contains("private-marker"));
    }
    assert!(!prepare(&req).to_string().contains("continuation_token"));
}

#[tokio::test]
async fn private_failures_report_known_causes_without_replaying_tools_or_secrets() {
    let req = request();
    let mut base = frames();
    let success = base.pop().unwrap();
    for (mut error, label) in [
        (
            json!({"event_type":"error","error":{"code":null,"error_type":"MISSING_THOUGHT_SIGNATURE","message":"private-marker"}}),
            "thought signature",
        ),
        (
            json!({"event_type":"error","error":{"code":400,"error_type":"MISSING_THOUGHT_SIGNATURE","message":"private-marker"}}),
            "thought signature",
        ),
        (
            json!({"event_type":"interaction.completed","interaction":{"status":"failed","errors":[{"code":"","message":"private-marker"},{"code":"CONTENT_BLOCKED"}]}}),
            "blocked",
        ),
        (
            json!({"event_type":"interaction.completed","interaction":{"status":"cancelled"}}),
            "cancelled",
        ),
        (
            json!({"event_type":"interaction.cancelled","message":"private-marker"}),
            "cancelled",
        ),
        (
            json!({"event_type":"error","error":{"code":"private-marker","message":"private-marker"}}),
            "Malformed",
        ),
        (
            json!({"event_type":"interaction.completed","interaction":{"status":"requires_continuation","continuation_token":""}}),
            "Malformed",
        ),
    ] {
        error["usage"] = json!({"total_output_tokens":102});
        let events = decode(
            &req,
            &format!("{}{}{success}", base.concat(), wire([error])),
        )
        .await;
        assert_failed(&events);
        assert!(matches!(&events[events.len() - 2],
            Ok(StreamChunk::Usage(tokens)) if tokens.output_tokens >= 102));
        let error = events.last().unwrap().as_ref().unwrap_err();
        assert!(error.to_string().contains(label), "expected {label}");
        assert!(!error.is_retryable());
    }
    assert!(!prepare(&req).to_string().contains("continuation_token"));
}

#[tokio::test]
async fn terminal_status_updates_wait_for_the_final_bill_and_never_commit_pending_calls() {
    let req = request();
    for status in ["incomplete", "requires_continuation", "cancelled", "failed"] {
        let body = wire([
            json!({"event_type":"interaction.created","interaction":{"status":"in_progress","id":"wire-only-123"}}),
            json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"private-marker","name":"read","arguments":{}}}),
            json!({"event_type":"step.delta","index":0,"delta":{"type":"arguments_delta","arguments":"{\"path\":\"b.txt"}}),
            json!({"event_type":"interaction.status_update","interaction_id":"wire-only-123","status":status,"continuation_token":"private-marker",
                "usage":{"total_input_tokens":100,"total_cached_tokens":30,"total_output_tokens":2}}),
            json!({"event_type":"interaction.completed","interaction":{"id":"wire-only-123","status":status,"continuation_token":"private-marker",
                "usage":{"total_output_tokens":9,"total_thought_tokens":11,"total_tool_use_tokens":3}}}),
        ]);
        let events = decode(&req, &body).await;
        no_execution(&events);
        assert!(!format!("{events:?}").contains("private-marker"));
        assert_eq!(events.len(), 3, "{status}: {events:?}");
        assert_eq!(
            events[1],
            Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: 103,
                cache_read_tokens: 30,
                output_tokens: 20,
                cache_write_tokens: 0
            }))
        );
        if status == "incomplete" {
            assert_eq!(
                events[2],
                Ok(StreamChunk::Done {
                    stop_reason: "length".into()
                })
            );
        } else {
            assert_failed(&events);
            let error = events[2].as_ref().unwrap_err();
            assert!(!error.is_retryable());
            if status == "requires_continuation" {
                assert!(error.to_string().contains("additional interaction"));
            }
        }
        let next = prepare(&req);
        assert_eq!(next["store"], false);
        assert!(
            next.get("continuation_token").is_none()
                && next.get("previous_interaction_id").is_none()
        );
        assert!(!next.to_string().contains("private-marker"));
    }
}

#[tokio::test]
async fn incomplete_or_invalid_status_cannot_be_overwritten_to_release_a_closed_tool() {
    let req = request();
    let mut parts = frames();
    let finish = parts.pop().unwrap();
    for update in [
        json!({"event_type":"interaction.status_update"}),
        json!({"event_type":"interaction.status_update","status":null}),
        json!({"event_type":"interaction.status_update","status":"incomplete"}),
        json!({"event_type":"interaction.status_update","status":"requires_continuation","continuation_token":"private-marker"}),
        json!({"event_type":"interaction.status_update","status":"cancelled"}),
        json!({"event_type":"interaction.status_update","status":"failed"}),
    ] {
        let body = format!("{}{}{finish}", parts.concat(), wire([update]));
        assert_failed(&decode(&req, &body).await);
    }
}

#[test]
fn a_text_tool_result_cannot_match_another_sessions_call() {
    let mut req = request();
    let owner = req.messages[0].session_id;
    req.messages.push(Message::new(
        owner,
        Role::Assistant,
        vec![MessagePart::tool_call("same", "read", json!({}))],
        1,
    ));
    req.messages.push(Message::new(
        Uuid::new_v4(),
        Role::Tool,
        vec![MessagePart::tool_result(
            "same",
            "read",
            "private-marker",
            false,
            false,
        )],
        2,
    ));
    let rejected = direct()
        .prepare(&req, false)
        .err()
        .expect("foreign tool result must be rejected");
    assert!(!rejected.to_string().contains("private-marker"));
    req.messages[2].session_id = owner;
    let body = prepare(&req);
    assert_eq!(body["input"][2]["call_id"], "same");
    assert_eq!(body["input"][2]["result"], "private-marker");
}

#[tokio::test]
async fn rejected_step_start_never_publishes_unvalidated_initial_content() {
    let req = request();
    let valid = json!({"event_type":"step.start","index":0,"step":{"type":"model_output","content":[{"type":"text","text":"ok"}]}});
    let overlapping = json!({"event_type":"step.start","index":1,"step":{"type":"thought","summary":[{"type":"text","text":"private-marker"}]}});
    let bad_part = json!({"event_type":"step.start","index":0,"step":{"type":"model_output","content":[{"type":"text","text":"private-marker"},{"type":"image"}]}});
    for steps in [vec![valid, overlapping], vec![bad_part]] {
        let events = decode(&req, &wire(steps)).await;
        assert_failed(&events);
    }
}

#[tokio::test]
async fn foreign_interaction_usage_never_overwrites_the_current_request() {
    let req = request();
    let events=decode(&req,&wire([
        json!({"event_type":"interaction.created","interaction":{"id":"owner","status":"in_progress","usage":{"total_input_tokens":8}}}),
        json!({"event_type":"interaction.status_update","interaction_id":"private-marker","status":"in_progress","usage":{"total_input_tokens":90000,"total_cached_tokens":500}}),
    ])).await;
    assert_failed(&events);
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        Ok(StreamChunk::Usage(TokenUsage {
            input_tokens: 8,
            ..TokenUsage::default()
        }))
    );
}

#[tokio::test]
async fn successful_checkpoint_keeps_tool_signatures_but_drops_all_transport_cursors() {
    let mut req = request();
    let mut parts = frames();
    parts.insert(3,wire([json!({"event_type":"interaction.status_update","status":"in_progress","interaction_id":"wire-only-123",
        "event_id":"private-event-id","continuation_token":"private-marker"})]));
    let events = decode(&req, &parts.concat()).await;
    let record = events
        .into_iter()
        .find_map(|event| match event.unwrap() {
            StreamChunk::ProviderReplay(record) => Some(record),
            _ => None,
        })
        .unwrap();
    let data = record.data.to_string();
    results(&mut req, record);
    let next = prepare(&req).to_string();
    assert!(next.contains("opaque-call"));
    for secret in [
        "private-event-id",
        "private-marker",
        "wire-only-123",
        "continuation_token",
        "previous_interaction_id",
    ] {
        assert!(!data.contains(secret));
        assert!(!next.contains(secret));
    }
}

#[test]
fn structured_interactions_preserve_stateless_inputs_tools_and_previous_turns() {
    let schema = json!({"type":"object","properties":{"item":{"type":"integer"}},"required":["item"],"additionalProperties":false});
    for req in [request(), recording_request()] {
        let (endpoint, protocol, mut body) = direct().prepare(&req, false).unwrap();
        assert_eq!(endpoint, ENDPOINT);
        assert!(matches!(protocol, Protocol::Interactions(_)));
        let original = body.clone();
        protocol.constrain(&mut body, &schema).unwrap();
        let format = body.as_object_mut().unwrap().remove("response_format");
        assert_eq!(
            format,
            Some(json!({"type":"text","mime_type":"application/json","schema":schema}))
        );
        assert_eq!(body, original);
        assert!(direct()
            .prepare(&req, false)
            .unwrap()
            .2
            .get("response_format")
            .is_none());
    }
}

#[test]
fn structured_outputs_do_not_downgrade_to_json_mode_on_deepseek() {
    let mut req = request();
    req.model_id = "deepseek-v4-pro".into();
    req.messages[0].parts = vec![MessagePart::text("shape")];
    req.reasoning_effort = None;
    let client = provider("deepseek", "https://api.deepseek.com/v1", KEY);
    let (_, protocol, mut body) = client.prepare(&req, false).unwrap();
    assert!(matches!(protocol, Protocol::DeepSeek(_)));
    let original = body.clone();
    let err = protocol
        .constrain(&mut body, &json!({"type":"object"}))
        .unwrap_err();
    assert!(matches!(
        err,
        opencode_core::ProviderError::Unsupported { .. }
    ));
    assert_eq!(body, original);
}

#[tokio::test]
async fn unsigned_visible_thought_and_function_need_no_native_replay() {
    let mut req = request();
    let body = wire([
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","summary":[{"type":"text","text":"Compare files"}]}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"step.start","index":1,"step":{"type":"function_call","id":"plain","name":"read","arguments":{"path":"demo"}}}),
        json!({"event_type":"step.stop","index":1}),
        json!({"event_type":"interaction.completed","interaction":{"status":"completed"}}),
    ]);
    let chunks = decode(&req, &body)
        .await
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        chunks,
        vec![
            StreamChunk::ReasoningDelta("Compare files".into()),
            StreamChunk::ToolCallStart {
                call_id: "plain".into(),
                name: "read".into()
            },
            StreamChunk::ToolCallArgsDelta {
                call_id: "plain".into(),
                delta: r#"{"path":"demo"}"#.into()
            },
            StreamChunk::Done {
                stop_reason: "tool_calls".into()
            },
        ]
    );
    let owner = req.messages[0].session_id;
    req.messages.push(Message::new(
        owner,
        Role::Assistant,
        vec![
            MessagePart::reasoning("Compare files", None),
            MessagePart::tool_call("plain", "read", json!({"path":"demo"})),
        ],
        1,
    ));
    req.messages.push(Message::new(
        owner,
        Role::Tool,
        vec![MessagePart::tool_result(
            "plain", "read", "done", false, false,
        )],
        2,
    ));
    let next = prepare(&req);
    assert_eq!(next["input"][1]["type"], "function_call");
    assert_eq!(next["input"][1]["id"], "plain");
    assert_eq!(next["input"][1]["arguments"]["path"], "demo");
    assert!(next["input"][1].get("signature").is_none());
    assert_eq!(next["input"][2]["type"], "function_result");
    assert!(!next.to_string().contains("Compare files"));
}
