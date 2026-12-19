use super::*;
use crate::openai_compat::{
    OpenAiCompatConfig, OpenAiCompatProvider, PrivateHistory, ResponseState,
};
use opencode_core::{image::encode_base64, StreamChunk, ToolDefinition};
use serde_json::json;

const BASE: &str = "https://openrouter.ai/api/v1";
const MODEL: &str = "deepseek/deepseek-v4.1-flash-1214";
const KEY: &str = "synthetic-credential";
const PARSED: &str = "PRIVATE parsed passage";
const HASH: &str = "PRIVATE-UPSTREAM-HASH";
const IMAGE: &str = "data:image/png;base64,iVBORw0KGgo=";

fn client(provider: &str, base: &str, key: &str) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: base.to_owned(),
        api_key: key.to_owned(),
    })
    .with_provider_id(provider)
}

fn native() -> OpenAiCompatProvider {
    client("openrouter", BASE, KEY)
}

fn message(id: u128, role: Role, parts: Vec<MessagePart>) -> Message {
    Message {
        session_id: Uuid::from_u128(91),
        id: Uuid::from_u128(id),
        role,
        parts,
        created_at: 71,
    }
}

fn pdf(name: &str, bytes: &[u8]) -> MessagePart {
    MessagePart::document("application/pdf", encode_base64(bytes), Some(name.into()))
}

fn request() -> CompletionRequest {
    CompletionRequest {
        model_id: MODEL.into(),
        system_prompt: "Use the file.".into(),
        messages: vec![
            message(1, Role::User, vec![MessagePart::text("Previous")]),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call("prep", "read", json!({}))],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "prep",
                    "read",
                    "Visible tool result",
                    false,
                    false,
                )],
            ),
            message(
                4,
                Role::User,
                vec![
                    MessagePart::text("Summarize"),
                    pdf("report.pdf", b"%PDF-1.4\nfirst"),
                ],
            ),
        ],
        tools: vec![ToolDefinition::new(
            "read",
            "Read a file",
            json!({"type":"object"}),
        )],
        max_tokens: 128,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: Vec::new(),
    }
}

fn file() -> Value {
    json!({"type":"file","file":{
        "name":"report.pdf","hash":HASH,"content":[
            {"type":"text","text":PARSED},
            {"type":"image_url","image_url":{"url":IMAGE}}
        ]
    }})
}

fn start(client: &OpenAiCompatProvider, req: &CompletionRequest) -> ResponseState {
    let (_, protocol, _) = client.prepare(req, false).unwrap();
    let mut state = ResponseState::new(Box::pin(futures::stream::empty()), KEY.to_owned());
    state.set_protocol(protocol);
    state
}

fn delta(state: &mut ResponseState, value: Value) {
    state.handle_json(&json!({"choices":[{"index":0,"delta":value}]}));
}

fn finish(state: &mut ResponseState, reason: &str) {
    state.handle_json(&json!({"choices":[{"index":0,"delta":{},"finish_reason":reason}]}));
    state.finalize_on_eof();
}

fn captured(state: &ResponseState) -> bool {
    state.queue.iter().any(|item| {
        matches!(item, Ok(StreamChunk::ProviderReplay(record)) if record.provider == PROVIDER)
    })
}

fn assert_redacted(text: &str) {
    for secret in [KEY, PARSED, HASH, IMAGE, "PRIVATE-URL"] {
        assert!(!text.contains(secret));
    }
}

fn continued(mut req: CompletionRequest, tool: bool, batches: Vec<Value>) -> CompletionRequest {
    let mut state = start(&native(), &req);
    if tool {
        delta(
            &mut state,
            json!({"reasoning_details":[
                {"type":"reasoning.encrypted","data":"opaque-proof","index":0}
            ]}),
        );
    }
    delta(&mut state, json!({"content":"Answer"}));
    for annotations in batches {
        delta(&mut state, json!({"annotations":annotations}));
    }
    if tool {
        delta(
            &mut state,
            json!({"tool_calls":[{
                "index":0,"id":"call_A","function":{"name":"read","arguments":"{}"}
            }]}),
        );
    }
    assert!(!captured(&state));
    finish(&mut state, if tool { "tool_calls" } else { "stop" });
    assert_redacted(&format!("{:?}", state.queue));
    let mut parts = Vec::new();
    for item in state.queue {
        match item.unwrap() {
            StreamChunk::ProviderReplay(record) => parts.push(MessagePart::ProviderReplay(record)),
            StreamChunk::TextDelta(text) => parts.push(MessagePart::text(text)),
            StreamChunk::ToolCallStart { call_id, name } => {
                parts.push(MessagePart::tool_call(call_id, name, json!({})))
            }
            StreamChunk::ToolCallArgsDelta { delta, .. } => assert_eq!(delta, "{}"),
            StreamChunk::Done { .. } => {}
            _ => panic!("unexpected content emitted by the provider"),
        }
    }
    parts.push(MessagePart::step_meta(&req.model_id, 1, 1, 0, 0, 0.0));
    let assistant = message(5, Role::Assistant, parts);
    let public = serde_json::to_string(&assistant.public_parts().collect::<Vec<_>>()).unwrap();
    assert_redacted(&public);
    assert!(!public.contains("file_v1"));
    let serialized = serde_json::to_string(&assistant).unwrap();
    assert_redacted(&serialized);
    req.messages
        .push(serde_json::from_str(&serialized).unwrap());
    req.messages.push(if tool {
        message(
            6,
            Role::Tool,
            vec![MessagePart::tool_result(
                "call_A", "read", "Done.", false, false,
            )],
        )
    } else {
        message(6, Role::User, vec![MessagePart::text("Follow up")])
    });
    req
}

fn assert_no_annotations(client: &OpenAiCompatProvider, req: &CompletionRequest) {
    let (_, _, body) = client.prepare(req, false).unwrap();
    let rendered = body.to_string();
    assert_redacted(&rendered);
    assert!(!rendered.contains("annotations") && !rendered.contains("file_v1"));
    assert!(rendered.contains("Answer"));
}

#[test]
fn restores_the_original_document_with_authenticated_annotations_only_on_chat() {
    let first = json!([{"type":"url_citation","url_citation":{"url":"PRIVATE-URL"}},file()]);
    let req = continued(request(), true, vec![first, json!([file()])]);
    let (_, protocol, body) = native().prepare(&req, false).unwrap();
    assert!(matches!(
        protocol.private_history(&body),
        Some(PrivateHistory::OpenRouter)
    ));
    let messages = body["messages"].as_array().unwrap();
    let assistant = &messages[5];
    assert_eq!(assistant["content"], "Answer");
    assert_eq!(assistant["tool_calls"][0]["id"], "call_A");
    assert_eq!(assistant["reasoning_details"][0]["data"], "opaque-proof");
    assert!(assistant["annotations"] == json!([file()]));
    assert_eq!(messages[6]["tool_call_id"], "call_A");
    assert_eq!(
        body.to_string()
            .matches("data:application/pdf;base64,")
            .count(),
        1
    );
    assert!(!body.to_string().contains("PRIVATE-URL"));
    assert!(!body.to_string().contains("file_v1"));
    assert!(body.get("plugins").is_none());

    let mut state = start(&native(), &req);
    delta(
        &mut state,
        json!({"content":"Another answer","annotations":[file()]}),
    );
    finish(&mut state, "stop");
    assert!(
        !captured(&state),
        "do not persist another copy on a tool step"
    );
}

#[test]
fn response_with_files_only_preserves_the_narrow_wire_shape() {
    let mut anonymous = file();
    anonymous["file"].as_object_mut().unwrap().remove("name");
    let req = continued(request(), false, vec![json!([anonymous])]);
    let (_, protocol, body) = native().prepare(&req, false).unwrap();
    assert!(matches!(
        protocol.private_history(&body),
        Some(PrivateHistory::OpenRouter)
    ));
    let assistant = &body["messages"][5];
    assert!(assistant["annotations"][0] == anonymous);
    assert!(assistant.get("reasoning").is_none());
    assert!(assistant.get("reasoning_details").is_none());
    assert_eq!(body["messages"][6]["content"], "Follow up");
}

#[test]
fn rejects_foreign_model_credentials_endpoints_and_changed_conversation() {
    let original = continued(request(), true, vec![json!([file()])]);
    assert!(native().prepare(&original, false).unwrap().2["messages"][5]["annotations"].is_array());
    for adapter in [
        client("other", BASE, KEY),
        client("openrouter", BASE, "rotated"),
        client("openrouter", BASE, ""),
        client("openrouter", BASE, "public"),
        client("openrouter", "https://openrouter.ai.invalid/api/v1", KEY),
        client("openrouter", &format!("{BASE}/responses"), KEY),
    ] {
        assert_no_annotations(&adapter, &original);
    }
    for change in 0..19 {
        let mut req = original.clone();
        match change {
            0 => req.model_id = "x-ai/grok-4.7".into(),
            1 => req.model_id = "openrouter/free".into(),
            2 => req.model_id = "~recursive/flint-latest:free".into(),
            3 => req.system_prompt.push('!'),
            4 => req.tools[0].description.push('!'),
            5 => req.messages[0].parts = vec![MessagePart::text("changed")],
            6 => {
                req.messages[1].parts[0] =
                    MessagePart::tool_call("prep", "read", json!({"path":"x"}))
            }
            7 => {
                req.messages[2].parts[0] =
                    MessagePart::tool_result("prep", "read", "edited", false, false)
            }
            8 => req.messages[3].parts[0] = MessagePart::text("Another task"),
            9 => req.messages[3].parts[1] = pdf("other.pdf", b"%PDF-1.4\nfirst"),
            10 => req.messages[3].parts[1] = pdf("report.pdf", b"%PDF-1.4\nsecond"),
            11 => req.messages[3].parts.truncate(1),
            12 => req.messages[3].id = Uuid::from_u128(92),
            13 => req.messages[0].session_id = Uuid::from_u128(92),
            14 => req.messages[4].parts[0] = MessagePart::text("Answer changed"),
            15 => {
                req.messages[4].parts[1] =
                    MessagePart::tool_call("call_A", "read", json!({"path":"x"}))
            }
            16 => {
                *req.messages[4].parts.last_mut().unwrap() =
                    MessagePart::step_meta("different", 1, 1, 0, 0, 0.0)
            }
            17 => req.messages[4].id = req.messages[3].id,
            _ => {
                for message in &mut req.messages {
                    message.session_id = Uuid::from_u128(93);
                }
            }
        }
        assert_no_annotations(&native(), &req);
    }
}

#[test]
fn batches_must_cover_every_original_file_once_without_conflicting_deltas() {
    let mut two = request();
    two.messages[3]
        .parts
        .push(pdf("two.pdf", b"%PDF-1.7\nsecond"));
    let mut second = file();
    second["file"]["name"] = json!("two.pdf");
    second["file"]["hash"] = json!("SECOND");
    let expected = json!([second, file()]);
    let req = continued(two.clone(), false, vec![json!([second]), json!([file()])]);
    let (_, _, body) = native().prepare(&req, false).unwrap();
    assert!(body["messages"][5]["annotations"] == expected);

    let mut same_hash = second.clone();
    same_hash["file"]["hash"] = json!(HASH);
    let mut conflicting = file();
    conflicting["file"]["content"][0]["text"] = json!("changed");
    let mut no_name = second.clone();
    no_name["file"].as_object_mut().unwrap().remove("name");
    for batches in [
        vec![json!([file()])],
        vec![json!([file(), same_hash])],
        vec![json!([file(), second]), json!([conflicting])],
        vec![json!([file(), no_name])],
        vec![json!([file(), second]), json!({"type":"file"})],
    ] {
        assert_no_annotations(&native(), &continued(two.clone(), false, batches));
    }
}

#[test]
fn rejects_untrusted_files_and_oversize_data_without_losing_the_reply() {
    for change in 0..14 {
        let mut entry = file();
        match change {
            0 => entry["file"]["name"] = json!("another.pdf"),
            1 => entry["file"]["content"] = json!([]),
            2 => entry["file"]["hash"] = json!(""),
            3 => entry["file"]["extra"] = json!("PRIVATE"),
            4 => entry["type"] = json!("file_citation"),
            5 => {
                entry["file"]["content"][1]["image_url"]["url"] =
                    json!("https://invalid.example/PRIVATE")
            }
            6 => {
                entry["file"]["content"][1]["image_url"]["url"] =
                    json!("data:image/png;base64,bm90LXBuZw==")
            }
            7 => {
                entry["file"]["content"][1]["image_url"]["url"] =
                    json!("data:image/jpeg;base64,iVBORw0KGgo=")
            }
            8 => entry["file"]["content"][0] = json!({"type":"tool_call","text":PARSED}),
            9 => entry["file"]["content"][0]["text"] = Value::String("\0".repeat(MAX_JSON / 5)),
            10 => entry["file"]["content"][0]["text"] = Value::String("x".repeat(MAX_JSON + 1)),
            11 => {
                entry["file"]["content"] =
                    Value::Array(vec![json!({"type":"text","text":"x"}); MAX_PARTS + 1])
            }
            12 => {
                entry["file"]["content"] = Value::Array(vec![
                    json!({"type":"image_url","image_url":{"url":IMAGE}});
                    MAX_IMAGES + 1
                ])
            }
            _ => entry["file"]["content"][0]["text"] = Value::Null,
        }
        let req = continued(request(), false, vec![json!([entry])]);
        assert_no_annotations(&native(), &req);
        assert!(!req.messages[4]
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::ProviderReplay(_))));
    }
    let mut invalid = request();
    invalid.messages[3].parts[1] = pdf("report.pdf", b"not actually a PDF");
    assert_no_annotations(&native(), &continued(invalid, false, vec![json!([file()])]));
}

#[test]
fn interrupted_failed_dynamic_or_unauthenticated_turns_never_commit_files() {
    for reason in [
        "error",
        "length",
        "content_filter",
        "refusal",
        "network_error",
    ] {
        let mut state = start(&native(), &request());
        delta(
            &mut state,
            json!({"content":"Answer","annotations":[file()]}),
        );
        assert!(!captured(&state));
        finish(&mut state, reason);
        assert!(!captured(&state));
        assert_redacted(&format!("{:?}", state.queue));
    }
    let mut state = start(&native(), &request());
    delta(
        &mut state,
        json!({"content":"Answer","annotations":[file()]}),
    );
    state.handle_event("error", PARSED);
    assert!(!captured(&state));
    assert_redacted(&format!("{:?}", state.queue));

    for (model, key) in [
        (MODEL, "public"),
        (MODEL, "  "),
        (MODEL, " PUBLIC "),
        ("openrouter/free", KEY),
        ("~recursive/flint-latest:free", KEY),
    ] {
        let mut req = request();
        req.model_id = model.into();
        let mut state = start(&client("openrouter", BASE, key), &req);
        delta(
            &mut state,
            json!({"content":"Answer","annotations":[file()]}),
        );
        finish(&mut state, "stop");
        assert!(!captured(&state));
    }
    let mut state = start(&native(), &request());
    delta(&mut state, json!({"annotations":[file()]}));
    finish(&mut state, "stop");
    assert!(!captured(&state));
}

#[test]
fn forged_replay_markers_never_turn_ciphertext_into_reasoning_or_plaintext() {
    let original = continued(request(), false, vec![json!([file()])]);
    for change in 0..4 {
        let mut req = original.clone();
        let MessagePart::ProviderReplay(record) = &mut req.messages[4].parts[1] else {
            panic!("expected the sealed provider record");
        };
        assert_eq!(record.provider, PROVIDER);
        match change {
            0 => record.provider = "openrouter_chat".into(),
            1 => record.data["blocks"][0]["file_v1"] = json!("malformed"),
            2 => record.data["tag"] = json!("edited"),
            _ => record.data["blocks"][0] = file(),
        }
        assert_no_annotations(&native(), &req);
    }
}

#[test]
fn encrypted_records_are_randomized_and_authenticated_before_decoding() {
    let key = [9; 32];
    let context = blake3::hash(b"credential-scoped prompt");
    let payload = || Zeroizing::new(PARSED.as_bytes().to_vec());
    let sealed = seal::encrypt(&key, &context, payload()).unwrap();
    let repeated = seal::encrypt(&key, &context, payload()).unwrap();
    assert_ne!(sealed, repeated);
    assert_redacted(&sealed);
    assert!(seal::decrypt(&key, &context, &sealed).unwrap().as_slice() == PARSED.as_bytes());
    assert!(seal::decrypt(&[1; 32], &context, &sealed).is_none());
    assert!(seal::decrypt(&key, &blake3::hash(b"edited"), &sealed).is_none());
    let raw = decode_base64(&sealed).unwrap();
    for index in [0, 32, 44, raw.len() - 1] {
        let mut changed = raw.clone();
        changed[index] ^= 1;
        assert!(seal::decrypt(&key, &context, &encode_base64(&changed)).is_none());
    }
    for invalid in [
        "x".to_owned(),
        encode_base64(&raw[..29]),
        "A".repeat(MAX_JSON * 2),
    ] {
        assert!(seal::decrypt(&key, &context, &invalid).is_none());
    }
}

#[test]
fn reported_route_drift_ambiguous_choices_and_post_finish_metadata_are_not_replayed() {
    for event in [
        json!({"model":"different","choices":[]}),
        json!({"choices":[{"index":1,"delta":{}}]}),
        json!({"choices":[{"index":0,"delta":{}},{"index":1,"delta":{}}]}),
        json!({"choices":[{"index":0,"error":{"message":PARSED}}]}),
        json!({"choices":[{"index":0,"delta":{"error":{"message":PARSED}}}]}),
    ] {
        let mut state = start(&native(), &request());
        delta(
            &mut state,
            json!({"content":"Answer","annotations":[file()]}),
        );
        state.handle_json(&event);
        finish(&mut state, "stop");
        assert!(!captured(&state));
        assert_redacted(&format!("{:?}", state.queue));
    }
    let mut state = start(&native(), &request());
    state.handle_json(&json!({"model":MODEL,"choices":[{
        "index":0,"delta":{"content":"Answer","annotations":[file()]},"finish_reason":"stop"
    }]}));
    delta(&mut state, json!({"annotations":[file()]}));
    state.finalize_on_eof();
    assert!(!captured(&state));
}

#[test]
fn malformed_file_metadata_does_not_replace_valid_signed_reasoning() {
    let mut invalid = file();
    invalid["file"]["hash"] = Value::Null;
    let req = continued(request(), true, vec![json!([invalid])]);
    let (_, _, body) = native().prepare(&req, false).unwrap();
    let assistant = &body["messages"][5];
    assert!(assistant.get("annotations").is_none());
    assert_eq!(assistant["reasoning_details"][0]["data"], "opaque-proof");
    assert_redacted(&body.to_string());
}
