use super::*;
use crate::openai_compat::{
    responses_request, responses_stream::Decoder, OpenAiCompatConfig, OpenAiCompatProvider,
    PrivateHistory, Protocol, ResponseState,
};
use opencode_core::{StreamChunk, ToolDefinition};

const ENDPOINT: &str = "https://api.openai.com/v1/responses";
const INPUT: &str = "*** Begin Patch\n*** Update File: lib.rs\n@@ fn example() {\n-    old();\n+    println!(\"private △\");\n }\n*** End Patch\n";

fn client(id: &str, url: &str, key: &str) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: url.into(),
        api_key: key.into(),
    })
    .with_provider_id(id)
}

fn direct() -> OpenAiCompatProvider {
    client("openai", ENDPOINT, "test-key")
}

fn request() -> CompletionRequest {
    CompletionRequest {
        model_id: "gpt-6.3-astra".into(),
        system_prompt: "test".into(),
        messages: vec![Message::text(Uuid::from_u128(1), Role::User, "edit", 1)],
        tools: vec![
            ToolDefinition::new("read", "read", json!({"type":"object"})),
            ToolDefinition::new(
                NAME,
                "patch",
                json!({
                    "type":"object","required":["patch"],"additionalProperties":false,
                    "properties":{"patch":{"type":"string","description":"patch text"}}
                }),
            ),
        ],
        max_tokens: 4096,
        temperature: None,
        reasoning_effort: None,
        prompt_cache_breakpoints: vec![],
    }
}

fn decoder(req: &CompletionRequest) -> Decoder {
    let (_, Protocol::Responses { scope, report_tier }, _) = direct().prepare(req, false).unwrap()
    else {
        panic!("expected Responses")
    };
    Decoder::new(scope, report_tier)
}

fn state() -> ResponseState {
    let mut state = ResponseState::new(Box::pin(futures::stream::empty()), "test-key".into());
    state.set_protocol(direct().prepare(&request(), false).unwrap().1);
    state
}

fn patch() -> Value {
    json!({"type":"custom_tool_call","id":"ctc_1","name":NAME,
        "call_id":"call_patch","input":INPUT,"status":"completed"})
}

fn added(index: usize) -> Value {
    let mut item = patch();
    item["input"] = json!("");
    item["status"] = json!("in_progress");
    json!({"type":"response.output_item.added","output_index":index,"item":item})
}

fn completed(output: Value) -> Value {
    json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":output,
        "usage":{"input_tokens":7,"output_tokens":3}}})
}

fn read() -> Value {
    json!({"type":"function_call","id":"fc_1","name":"read",
        "call_id":"call_read","arguments":"{}","status":"completed"})
}

#[test]
fn only_verified_responses_models_and_the_active_patch_schema_get_lark() {
    let native = direct();
    for id in [
        "gpt-6.3-astra",
        "gpt-6.2-sol",
        "gpt-6.1-terra",
        "gpt-6-luna",
        "gpt-6-sol",
        "gpt-5.6",
        "gpt-5.4-mini",
    ] {
        let mut req = request();
        req.model_id = id.into();
        let (_, protocol, body) = native.prepare(&req, false).unwrap();
        assert_eq!(body["tools"][0]["type"], "function");
        assert!(body["tools"][0].get("namespace").is_none());
        assert!(body["tools"][1].get("namespace").is_none());
        assert_eq!(body["tools"][1], tool());
        assert_eq!(body["tools"][1]["format"]["syntax"], "lark");
        assert!(body["tools"][1].get("parameters").is_none());
        assert!(matches!(
            protocol.private_history(&body),
            Some(PrivateHistory::Patch)
        ));
    }
    for provider in [
        client("mirror", ENDPOINT, "test-key"),
        client(
            "openai",
            "https://api.openai.com.invalid/v1/responses",
            "test-key",
        ),
        client("openai", "http://api.openai.com/v1/responses", "test-key"),
        client("openai", "https://api.openai.com/v1", "test-key"),
        client("openai", ENDPOINT, ""),
        client("openai", ENDPOINT, "public"),
    ] {
        assert_eq!(
            provider.prepare(&request(), false).unwrap().2["tools"][1]["type"],
            "function"
        );
    }
    for id in [
        "gpt-4.1",
        "gpt-6.3-astra-test",
        "openai/gpt-6.3-astra",
        "gpt-5.4-mini-test",
        "openai/gpt-5.4-mini",
        "gpt-5.4",
        "gpt-5.4-nano",
    ] {
        let mut req = request();
        req.model_id = id.into();
        assert_eq!(
            native.prepare(&req, false).unwrap().2["tools"][1]["type"],
            "function"
        );
    }
    for change in 0..8 {
        let mut req = request();
        match change {
            0 => req.tools.clear(),
            1 => req.tools.push(req.tools[1].clone()),
            2 => req
                .tools
                .push(ToolDefinition::new("edit", "edit", json!({}))),
            3 => req.tools[1].parameters["properties"]["other"] = json!({"type":"string"}),
            4 => req.tools[1].parameters["required"] = json!(["patchText"]),
            5 => req.tools[1].parameters["properties"]["patch"]["type"] = json!("integer"),
            6 => req.messages[0].session_id = Uuid::nil(),
            _ => req
                .messages
                .push(Message::text(Uuid::from_u128(2), Role::User, "other", 2)),
        }
        let (_, _, body) = native.prepare(&req, false).unwrap();
        assert!(body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["type"] == "function"));
        assert!(decoder(&req).event(&completed(json!([patch()]))).is_err());
    }
}

#[test]
fn custom_grammar_requires_closed_operations_and_real_edits() {
    assert!(valid_input(INPUT));
    assert!(valid_input("*** Begin Patch\n*** Add File: a\n+first\n+\n*** Delete File: b\n*** Update File: c\n*** Move to: d\n*** Update File: e\n@@\n context\n+new\n@@ line\n-old\n*** End of File\n*** End Patch"));
    for body in [
        "",
        "*** Add File: a",
        "*** Add File: a\nmissing prefix",
        "*** Update File: a\n@@",
        "*** Update File: a\n@@\n context",
        "*** Update File: a\n@@\n+ok\n@@",
        "*** Delete File: a\n+wrong",
        "*** Delete File:  ",
        "*** Move to: d",
        "*** Update File: a\n@@\n+ok\n*** End of File\n+late",
        "*** Delete File: a\n*** End Patch\n*** Delete File: b",
    ] {
        assert!(
            !valid_input(&format!("*** Begin Patch\n{body}\n*** End Patch\n")),
            "{body:?}"
        );
    }
    assert!(!valid_input(&format!("{INPUT}unexpected")));
    assert!(!valid_input(&INPUT.replace("lib.rs", "lib\0.rs")));
}

#[test]
fn mixed_parallel_calls_remain_buffered_then_replay_with_matching_output_types() {
    let mut req = request();
    let mut stream = decoder(&req);
    let mut opening = read();
    opening["arguments"] = json!("");
    opening["status"] = json!("in_progress");
    let (first, second) = INPUT.split_at(20);
    for event in [
        added(2),
        json!({"type":"response.output_item.added","output_index":1,"item":opening}),
        json!({"type":"response.custom_tool_call_input.delta","output_index":2,"item_id":"ctc_1","delta":first}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc_1","delta":"{}"}),
        json!({"type":"response.custom_tool_call_input.delta","output_index":2,"item_id":"ctc_1","delta":second}),
        json!({"type":"response.custom_tool_call_input.done","output_index":2,"item_id":"ctc_1","input":INPUT}),
        json!({"type":"response.output_item.done","output_index":2,"item":patch()}),
    ] {
        assert!(stream.event(&event).unwrap().is_empty());
    }
    let reasoning =
        json!({"type":"reasoning","id":"rs_1","summary":[],"encrypted_content":"private-cipher"});
    let chunks = stream
        .event(&completed(json!([reasoning, read(), patch()])))
        .unwrap();
    let [StreamChunk::ToolCallStart {
        call_id: read_id,
        name: read_name,
    }, StreamChunk::ToolCallArgsDelta {
        call_id: read_arg_id,
        delta: read_args,
    }, StreamChunk::ToolCallStart {
        call_id: patch_id,
        name: patch_name,
    }, StreamChunk::ToolCallArgsDelta {
        call_id: patch_arg_id,
        delta: patch_args,
    }, StreamChunk::ProviderReplay(record), StreamChunk::Usage(_), StreamChunk::Done { stop_reason }] =
        chunks.as_slice()
    else {
        panic!("unexpected terminal chunk sequence")
    };
    assert_eq!(read_id, "call_read");
    assert_eq!(read_name, "read");
    assert_eq!(read_arg_id, read_id);
    assert_eq!(read_args, "{}");
    assert_eq!(patch_id, "call_patch");
    assert_eq!(patch_name, NAME);
    assert_eq!(patch_arg_id, patch_id);
    let canonical: Value = serde_json::from_str(patch_args).unwrap();
    assert_eq!(canonical, json!({"patch":INPUT}));
    assert_eq!(stop_reason, "tool_calls");
    assert!(!record.data.to_string().contains("println!"));
    assert!(!format!("{record:?}").contains("private-cipher"));
    let session = req.messages[0].session_id;
    req.messages.push(Message::new(
        session,
        Role::Assistant,
        vec![
            MessagePart::tool_call(read_id, read_name, json!({})),
            MessagePart::tool_call(patch_id, patch_name, canonical),
            MessagePart::ProviderReplay(record.clone()),
        ],
        2,
    ));
    req.messages.push(Message::new(
        session,
        Role::Tool,
        vec![
            MessagePart::tool_result(patch_id, patch_name, "denied", true, false),
            MessagePart::tool_result(read_id, read_name, "contents", false, false),
        ],
        3,
    ));
    let (_, _, body) = direct().prepare(&req, false).unwrap();
    let items = &body["input"];
    assert_eq!(items[1]["encrypted_content"], "private-cipher");
    assert_eq!(items[2], read());
    assert_eq!(
        items[3],
        json!({"type":"custom_tool_call","id":"ctc_1","call_id":"call_patch","name":NAME,"input":INPUT})
    );
    assert_eq!(
        items[4],
        json!({"type":"custom_tool_call_output","call_id":"call_patch","output":"denied"})
    );
    assert_eq!(
        items[5],
        json!({"type":"function_call_output","call_id":"call_read","output":"contents"})
    );
}

fn native_history() -> CompletionRequest {
    native_history_for(request())
}

fn native_history_for(mut req: CompletionRequest) -> CompletionRequest {
    let chunks = decoder(&req).event(&completed(json!([patch()]))).unwrap();
    let proof = chunks
        .into_iter()
        .find_map(|chunk| match chunk {
            StreamChunk::ProviderReplay(record) => Some(record),
            _ => None,
        })
        .unwrap();
    let id = req.messages[0].session_id;
    req.messages.push(Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::tool_call("call_patch", NAME, json!({"patch":INPUT})),
            MessagePart::ProviderReplay(proof),
        ],
        2,
    ));
    req.messages.push(Message::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "call_patch",
            NAME,
            "ok",
            false,
            false,
        )],
        3,
    ));
    req
}

fn ordinary_history(body: &Value) {
    assert_eq!(body["input"][1]["type"], "function_call");
    assert_eq!(body["input"][1]["name"], NAME);
    assert!(body["input"][1].get("id").is_none());
    assert_eq!(body["input"][2]["type"], "function_call_output");
    assert!(!body["input"].to_string().contains("ctc_1"));
}

#[test]
fn mini_patch_stream_replays_only_for_the_checked_model_and_original_chat() {
    let mut req = request();
    req.model_id = "gpt-5.4-mini".into();
    let original = native_history_for(req);
    let provider = direct();
    let body = provider.prepare(&original, false).unwrap().2;
    assert_eq!(body["input"][1]["type"], "custom_tool_call");
    assert_eq!(body["input"][1]["input"], INPUT);
    assert_eq!(body["input"][2]["type"], "custom_tool_call_output");
    assert_eq!(body["tools"][1], tool());
    for mismatch in [
        client("other", ENDPOINT, "test-key"),
        client("openai", "https://gateway.test/v1/responses", "test-key"),
        client("openai", ENDPOINT, "different"),
    ] {
        ordinary_history(&mismatch.prepare(&original, false).unwrap().2);
    }
    for change in 0..4 {
        let mut changed = original.clone();
        match change {
            0 => changed.model_id = "gpt-5.6".into(),
            1 => changed
                .messages
                .iter_mut()
                .for_each(|row| row.session_id = Uuid::from_u128(33)),
            2 => changed.tools[1].parameters = json!({"type":"object"}),
            _ => changed.tools.clear(),
        }
        ordinary_history(&provider.prepare(&changed, false).unwrap().2);
    }
}

#[test]
fn authenticated_patch_replay_is_local_to_the_session_credentials_model_and_tool_pair() {
    let original = native_history();
    let native = direct();
    let (_, protocol, body) = native.prepare(&original, false).unwrap();
    assert_eq!(body["input"][1]["type"], "custom_tool_call");
    assert_eq!(body["input"][2]["type"], "custom_tool_call_output");
    let mode = protocol.private_history(&body).unwrap();
    let echo = json!({"error":{"code":"invalid_encrypted_content","message":INPUT}}).to_string();
    let safe = responses_request::private_error(mode, 400, &echo, true);
    assert!(!safe.contains("private"));
    assert_ne!(safe, "invalid_encrypted_content");

    for provider in [
        client("openai", ENDPOINT, "other-key"),
        client("openai", "https://relay.invalid/responses", "test-key"),
        client("mirror", ENDPOINT, "test-key"),
    ] {
        ordinary_history(&provider.prepare(&original, false).unwrap().2);
    }
    for change in 0..12 {
        let mut req = original.clone();
        match change {
            0 => req.model_id = "gpt-6.2-sol".into(),
            1 => req.tools.clear(),
            2 => {
                for row in &mut req.messages {
                    row.session_id = Uuid::from_u128(7);
                }
            }
            3 => {
                let MessagePart::ProviderReplay(record) = &mut req.messages[1].parts[1] else {
                    unreachable!()
                };
                record.data["items"][0][0] = json!("forged");
            }
            4 => {
                req.messages[1].parts[0] = MessagePart::tool_call(
                    "call_patch",
                    NAME,
                    json!({"patch":INPUT.replace("old","altered")}),
                )
            }
            5 => {
                req.messages[2].parts[0] =
                    MessagePart::tool_result("call_patch", "different", "wrong name", false, false)
            }
            6 => {
                req.messages[2].parts[0] =
                    MessagePart::tool_result("call_other", NAME, "wrong id", false, false)
            }
            7 => req.messages[0].parts[0] = MessagePart::text("different edit"),
            8 => req.messages[0].id = Uuid::new_v4(),
            9 => req.messages[2].session_id = Uuid::new_v4(),
            10 => req
                .messages
                .iter_mut()
                .for_each(|row| row.session_id = Uuid::nil()),
            _ => req.messages[1].parts.truncate(1),
        }
        let (_, _, body) = native.prepare(&req, false).unwrap();
        ordinary_history(&body);
    }
}

#[test]
fn earlier_function_history_and_current_chat_calls_stay_ordinary() {
    let mut req = native_history();
    let id = req.messages[0].session_id;
    req.messages.push(Message::new(
        id,
        Role::Assistant,
        vec![MessagePart::tool_call(
            "call_patch",
            NAME,
            json!({"patchText":"old unified diff"}),
        )],
        4,
    ));
    req.messages.push(Message::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "call_patch",
            NAME,
            "legacy",
            false,
            false,
        )],
        5,
    ));
    let (_, _, body) = direct().prepare(&req, false).unwrap();
    assert_eq!(body["input"][2]["type"], "custom_tool_call_output");
    assert_eq!(body["input"][3]["type"], "function_call");
    assert_eq!(body["input"][4]["type"], "function_call_output");
    assert_eq!(
        serde_json::from_str::<Value>(body["input"][3]["arguments"].as_str().unwrap()).unwrap(),
        json!({"patchText":"old unified diff"})
    );

    let (_, _, chat) = client(
        "openai",
        "https://api.openai.com/v1/chat/completions",
        "test-key",
    )
    .prepare(&req, false)
    .unwrap();
    assert_eq!(chat["tools"][1]["type"], "function");
    assert!(!chat.to_string().contains("ctc_1"));
    assert!(!chat.to_string().contains("custom_tool_call"));
}

#[test]
fn custom_input_done_is_not_enough_but_a_complete_output_item_is() {
    for finalized in [false, true] {
        let mut stream = decoder(&request());
        let mut opened = added(0);
        opened["item"].as_object_mut().unwrap().remove("status");
        assert!(stream.event(&opened).unwrap().is_empty());
        let input_done = json!({"type":"response.custom_tool_call_input.done","item_id":"ctc_1","output_index":0,"input":INPUT});
        assert!(stream.event(&input_done).unwrap().is_empty());
        if finalized {
            let mut item = patch();
            item.as_object_mut().unwrap().remove("status");
            assert!(stream
                .event(&json!({"type":"response.output_item.done","output_index":0,"item":item}))
                .unwrap()
                .is_empty());
        }
        let result = stream.event(&json!({"type":"response.completed","response":{"id":"resp_1"}}));
        assert_eq!(result.is_ok(), finalized);
        if finalized {
            assert!(
                matches!(result.unwrap().last(), Some(StreamChunk::Done {stop_reason}) if stop_reason=="tool_calls")
            );
        }
    }
}

#[test]
fn conflicting_or_untrusted_items_reject_the_entire_parallel_batch_and_keep_usage() {
    for (field, value) in [
        ("status", json!("incomplete")),
        ("name", json!("bash")),
        ("async", json!(true)),
        ("namespace", json!("forged")),
        ("caller", json!({"type":"program"})),
        ("arguments", json!("{}")),
        ("input", json!("*** Begin Patch\n*** Delete File: private")),
        ("input", json!(1)),
        ("id", json!("not an id")),
        ("id", Value::Null),
        ("id", json!("fc_1")),
        ("id", json!("call_patch")),
        ("call_id", json!("call_read")),
        ("call_id", json!("")),
    ] {
        let mut item = patch();
        item[field] = value;
        let mut state = state();
        state.handle_event("", &completed(json!([read(), item])).to_string());
        assert!(
            matches!(state.queue.pop_front(),Some(Ok(StreamChunk::Usage(u))) if u.input_tokens==7)
        );
        let error = state.queue.pop_front().unwrap().unwrap_err().to_string();
        assert!(!error.contains("private"));
        assert!(state.queue.is_empty());
    }
    let forged = json!({"id":"fc_patch","type":"function_call","call_id":"call_patch","name":NAME,"arguments":json!({"patch":INPUT}).to_string()});
    assert!(decoder(&request())
        .event(&completed(json!([forged])))
        .is_err());
    let mut legacy = request();
    legacy.model_id = "gpt-4.1".into();
    assert!(
        matches!(&decoder(&legacy).event(&completed(json!([forged]))).unwrap()[0],
        StreamChunk::ToolCallStart {name,..} if name==NAME)
    );
}

#[test]
fn patch_input_updates_cannot_change_the_namespace_of_a_mixed_batch() {
    for update in [
        json!({"type":"response.custom_tool_call_input.delta","delta":INPUT}),
        json!({"type":"response.custom_tool_call_input.done","input":INPUT}),
    ] {
        for namespace in [Value::Null, json!(""), json!("private-group"), json!(1)] {
            let mut stream = decoder(&request());
            let first = json!({"type":"response.output_item.done","output_index":0,"item":read()});
            assert!(stream.event(&first).unwrap().is_empty());
            assert!(stream.event(&added(1)).unwrap().is_empty());
            let mut event = update.clone();
            event["item_id"] = json!("ctc_1");
            event["output_index"] = json!(1);
            event["namespace"] = namespace.clone();
            let mut item = patch();
            item["namespace"] = Value::Null;
            let terminal = completed(json!([read(), item]));
            if namespace.is_null() {
                assert!(stream.event(&event).unwrap().is_empty());
                let chunks = stream.event(&terminal).unwrap();
                assert_eq!(
                    chunks
                        .iter()
                        .filter(|chunk| matches!(chunk, StreamChunk::ToolCallStart { .. }))
                        .count(),
                    2
                );
                assert!(
                    matches!(chunks.last(), Some(StreamChunk::Done { stop_reason }) if stop_reason=="tool_calls")
                );
            } else {
                let error = stream.event(&event).unwrap_err();
                assert!(!error.contains("private"));
                assert!(stream.event(&terminal).is_err());
            }
        }
    }
}

#[test]
fn mismatched_or_late_deltas_never_expose_patch_bytes() {
    let mut event = json!({"type":"response.custom_tool_call_input.delta","item_id":"ctc_1","output_index":0,"delta":"private"});
    assert!(decoder(&request()).event(&event).is_err());
    for (field, value) in [
        ("output_index", json!(1)),
        ("output_index", json!(-1)),
        ("item_id", json!("ctc_2")),
        ("item_id", Value::Null),
        ("type", json!("response.function_call_arguments.delta")),
        ("name", json!("bash")),
        ("call_id", json!("call_elsewhere")),
    ] {
        let mut stream = decoder(&request());
        stream.event(&added(0)).unwrap();
        let mut changed = event.clone();
        changed[field] = value;
        let error = stream.event(&changed).unwrap_err();
        assert!(!error.contains("private"));
        assert!(stream.event(&completed(json!([patch()]))).is_err());
    }
    for input in [INPUT.replace("old", "other"), format!("{INPUT}late")] {
        let mut stream = decoder(&request());
        stream.event(&added(0)).unwrap();
        event["delta"] = json!(input);
        assert!(stream.event(&event).unwrap().is_empty());
        assert!(stream.event(&completed(json!([patch()]))).is_err());
    }
}

#[test]
fn truncation_cancellation_refusal_and_event_mismatch_never_release_custom_calls() {
    for kind in [
        "response.failed",
        "response.cancelled",
        "error",
        "response.incomplete",
        "refusal",
        "mismatch",
        "sentinel",
        "eof",
    ] {
        let mut state = state();
        let mut item = patch();
        if kind == "response.incomplete" {
            item["status"] = json!("incomplete");
            item["input"] = json!("*** Begin Patch\n*** Update File: private");
        }
        state.handle_event(
            "",
            &json!({"type":"response.output_item.done","output_index":0,"item":item}).to_string(),
        );
        assert!(state.queue.is_empty());
        match kind {
            "eof" => state.finalize_on_eof(),
            "sentinel" => state.handle_event("","[DONE]"),
            "mismatch" => state.handle_event("response.failed", &completed(json!([patch()])).to_string()),
            "refusal" => state.handle_event("",&completed(json!([patch(),{"type":"message","content":[{"type":"refusal","refusal":"declined"}]}])).to_string()),
            "response.incomplete" => state.handle_event("",&json!({"type":kind,"response":{"id":"resp_1","status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"output_tokens":5},"output":[item]}}).to_string()),
            _ => state.handle_event("",&json!({"type":kind,"message":INPUT}).to_string()),
        }
        assert!(state.terminal && !state.queue.is_empty());
        assert!(state.queue.iter().all(|chunk| match chunk {
            Ok(StreamChunk::Usage(_) | StreamChunk::TextDelta(_)) => true,
            Ok(StreamChunk::Done { stop_reason }) =>
                matches!(stop_reason.as_str(), "length" | "refusal"),
            Err(error) => !error.to_string().contains("private"),
            _ => false,
        }));
        if kind == "response.incomplete" {
            assert!(
                matches!(state.queue.front(),Some(Ok(StreamChunk::Usage(u))) if u.output_tokens==5)
            );
        }
    }
}

#[test]
fn bound_call_count_total_streamed_input_and_individual_events() {
    let mut stream = decoder(&request());
    stream.event(&added(0)).unwrap();
    let mut event = json!({"type":"response.custom_tool_call_input.delta","item_id":"ctc_1","output_index":0,"delta":"x".repeat(MAX_INPUT)});
    assert!(stream.event(&event).unwrap().is_empty());
    event["delta"] = json!("x");
    assert!(stream.event(&event).is_err());

    let mut stream = decoder(&request());
    for i in 0..=MAX_CALLS {
        let mut event = added(i);
        event["item"]["id"] = json!(format!("ctc_{i}"));
        event["item"]["call_id"] = json!(format!("call_{i}"));
        assert_eq!(stream.event(&event).is_ok(), i < MAX_CALLS);
    }
    assert!(state().check_patch_event_size(MAX_EVENT).is_ok());
    assert!(state().check_patch_event_size(MAX_EVENT + 1).is_err());
}

#[test]
fn escaped_patch_input_and_literal_output_survive_streaming_and_authenticated_replay() {
    let input = concat!(
        "*** Begin Patch\n*** Add File: src/docs/世界.txt\n",
        r#"+{"url":"https:\/\/example.invalid/a/b","path":"C:\\docs\\a","start:":"\"quoted\""}"#,
        "\n+\t@@ *** End Patch\n*** End Patch\n"
    );
    let output = " null\n{\"url\":\"/a/b\"}\r\n \\\"△\t ";
    let mut req = request();
    let mut stream = decoder(&req);
    assert!(stream.event(&added(0)).unwrap().is_empty());
    // Split between the backslash and slash, and inside a quoted value.
    for part in input.split_inclusive('\\') {
        let frame = json!({"type":"response.custom_tool_call_input.delta","output_index":0,"item_id":"ctc_1","delta":part});
        let wire = serde_json::to_string(&frame).unwrap();
        assert!(stream
            .event(&serde_json::from_str(&wire).unwrap())
            .unwrap()
            .is_empty());
    }
    let mut item = patch();
    item["input"] = json!(input);
    let chunks = stream.event(&completed(json!([item]))).unwrap();
    let [StreamChunk::ToolCallStart { call_id, name }, StreamChunk::ToolCallArgsDelta {
        call_id: args_id,
        delta,
    }, StreamChunk::ProviderReplay(proof), StreamChunk::Usage(_), StreamChunk::Done { stop_reason }] =
        chunks.as_slice()
    else {
        panic!("invalid custom call sequence")
    };
    assert_eq!(call_id, args_id);
    assert_eq!(name, NAME);
    assert_eq!(stop_reason, "tool_calls");
    let canonical: Value = serde_json::from_str(delta).unwrap();
    assert_eq!(canonical, json!({"patch":input}));
    let session = req.messages[0].session_id;
    req.messages.push(Message::new(
        session,
        Role::Assistant,
        vec![
            MessagePart::tool_call(call_id, name, canonical),
            MessagePart::ProviderReplay(proof.clone()),
        ],
        2,
    ));
    req.messages.push(Message::new(
        session,
        Role::Tool,
        vec![MessagePart::tool_result(
            call_id, name, output, false, false,
        )],
        3,
    ));
    let (_, _, body) = direct().prepare(&req, false).unwrap();
    assert_eq!(body["input"][1]["type"], "custom_tool_call");
    assert_eq!(body["input"][1]["input"], input);
    assert_eq!(
        body["input"][2],
        json!({"type":"custom_tool_call_output","call_id":call_id,"output":output})
    );
}
