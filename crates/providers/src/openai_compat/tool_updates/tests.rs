use super::super::{responses_request, OpenAiCompatConfig, PrivateHistory};
use super::*;
use crate::tool_updates::tests::{advance, request, tool};
use opencode_core::{MessagePart, Role, ToolDefinition};

const MODEL: &str = "gpt-6.3-astra";
const URL: &str = responses_socket::ENDPOINT;

fn client(id: &str, url: &str) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(OpenAiCompatConfig {
        base_url: url.into(),
        api_key: "test".into(),
    })
    .with_provider_id(id)
}

fn step(provider: &OpenAiCompatProvider, req: &CompletionRequest) -> Value {
    let (url, _, mut body) = provider.prepare(req, false).unwrap();
    let plan = provider.stage_tool_additions(&url, req, &mut body).unwrap();
    provider.tool_history.accepted(plan);
    body
}

#[test]
fn tool_additions_replay_after_a_result_and_after_a_user_message() {
    let provider = client("openai", URL);
    let mut req = request(MODEL);
    let initial = step(&provider, &req);
    assert_eq!(initial, provider.prepare(&req, false).unwrap().2);
    advance(&mut req, &["glob", "grep"]);
    req.messages[1].parts = vec![MessagePart::tool_call("call_a", "read", json!({}))];
    req.messages[2].role = Role::Tool;
    req.messages[2].parts = vec![MessagePart::tool_result(
        "call_a", "read", "ok", false, false,
    )];
    let second = step(&provider, &req);
    assert_eq!(second["input"][2]["type"], "function_call_output");
    let original = provider.prepare(&req, false).unwrap().2;
    assert_eq!(
        second["input"][3],
        json!({"type":"additional_tools","role":"developer","tools":[original["tools"][1],original["tools"][2]]})
    );
    assert_eq!(second["input"][3]["tools"][0]["strict"], false);
    advance(&mut req, &["list"]);
    let next = step(&provider, &req);
    assert_eq!(
        &next["input"].as_array().unwrap()[..4],
        second["input"].as_array().unwrap()
    );
    assert_eq!(next["input"][5]["role"], "user");
    assert_eq!(next["input"][6]["tools"][0]["name"], "list");
    assert_eq!(next["tools"], initial["tools"]);
    assert_eq!(next, step(&provider, &req));
    let mut all = next["tools"].as_array().unwrap().clone();
    for entry in next["input"].as_array().unwrap() {
        if entry["type"] == "additional_tools" {
            all.extend_from_slice(entry["tools"].as_array().unwrap());
        }
    }
    assert_eq!(
        Value::Array(all),
        provider.prepare(&req, false).unwrap().2["tools"]
    );
    req.tools.remove(2);
    advance(&mut req, &[]);
    assert_eq!(
        step(&provider, &req),
        provider.prepare(&req, false).unwrap().2
    );
}

#[test]
fn custom_grammar_remains_unchanged_and_a_switch_to_plain_patch_falls_back() {
    let provider = client("openai", URL);
    let mut req = request(MODEL);
    req.tools.push(ToolDefinition::new("apply_patch","patch",json!({
        "type":"object","required":["patch"],"additionalProperties":false,"properties":{"patch":{"type":"string"}}
    })));
    let original = step(&provider, &req);
    assert_eq!(original["tools"][1]["type"], "custom");
    advance(&mut req, &["list"]);
    let next = step(&provider, &req);
    assert_eq!(next["tools"], original["tools"]);
    assert_eq!(next["input"][3]["tools"][0]["name"], "list");
    advance(&mut req, &["write"]);
    let (url, _, mut body) = provider.prepare(&req, false).unwrap();
    let original = body.clone();
    assert_eq!(original["tools"][1]["type"], "function");
    assert!(provider
        .stage_tool_additions(&url, &req, &mut body)
        .is_none());
    assert_eq!(body, original);
}

#[test]
fn unsupported_routes_and_incompatible_histories_leave_the_input_untouched() {
    for (id, url, model) in [
        ("openai", "https://relay.invalid/v1/responses", MODEL),
        (
            "openai",
            "https://api.openai.com/v1/chat/completions",
            MODEL,
        ),
        ("gateway", URL, MODEL),
        ("openai", URL, "gpt-5.4-mini"),
        ("openai", URL, "gpt-6.3-astra-test"),
    ] {
        let provider = client(id, url);
        let req = request(model);
        let mut body = provider.prepare(&req, false).unwrap().2;
        let original = body.clone();
        assert!(provider
            .stage_tool_additions(url, &req, &mut body)
            .is_none());
        assert_eq!(body, original);
    }
    let provider = client("openai", URL);
    for change in 0..6 {
        let mut req = request(MODEL);
        step(&provider, &req);
        advance(&mut req, &["list"]);
        let (url, _, mut body) = provider.prepare(&req, false).unwrap();
        match change {
            0 => body["text"] = json!({"format":{"type":"json_schema"}}),
            1 => body["input"][0] = json!({"type":"compaction"}),
            2 => body["input"][2]["role"] = json!("assistant"),
            3 => body["tools"][0]["name"] = json!("unknown"),
            4 => body["store"] = json!(true),
            _ => body["previous_response_id"] = json!("resp_other"),
        }
        let original = body.clone();
        assert!(
            provider
                .stage_tool_additions(&url, &req, &mut body)
                .is_none(),
            "{change}"
        );
        assert_eq!(body, original);
    }
}

#[test]
fn inline_tool_errors_never_echo_the_input_or_request_a_reasoning_retry() {
    let description = tool("sensitive-tool").description;
    let error =
        responses_request::private_error(PrivateHistory::ToolUpdate, 400, &description, true);
    assert!(!error.contains(&description));
    let rejection = responses_request::private_error(
        PrivateHistory::ToolUpdate,
        400,
        r#"{"error":{"code":"invalid_encrypted_content"}}"#,
        true,
    );
    assert_ne!(rejection, responses_request::REPLAY_REJECTION);
}

#[test]
fn new_sorted_mcp_functions_do_not_reorder_the_existing_grammar_and_helpers() {
    let provider = client("openai", URL);
    let mut req = request(MODEL);
    req.tools.push(ToolDefinition::new("apply_patch","patch",json!({
        "type":"object","required":["patch"],"additionalProperties":false,"properties":{"patch":{"type":"string"}}
    })));
    req.tools.push(tool("read_mcp_resource"));
    let first = step(&provider, &req);
    assert_eq!(first["tools"][1]["type"], "custom");
    advance(&mut req, &[]);
    req.tools.insert(0, tool("mcp_alpha"));
    req.tools.insert(2, tool("mcp_beta"));
    let next = step(&provider, &req);
    assert_eq!(next["tools"], first["tools"]);
    assert_eq!(next["input"][3]["tools"][0]["name"], "mcp_alpha");
    assert_eq!(next["input"][3]["tools"][1]["name"], "mcp_beta");
    advance(&mut req, &[]);
    req.tools.insert(1, tool("mcp_az"));
    let last = step(&provider, &req);
    assert_eq!(last["tools"], first["tools"]);
    assert_eq!(last["input"][3], next["input"][3]);
    assert_eq!(last["input"][6]["tools"][0]["name"], "mcp_az");
    assert_eq!(last, step(&provider, &req));
}

#[test]
fn a_separate_tool_free_title_keeps_the_primary_response_prefix() {
    let provider = client("openai", URL);
    let mut req = request(MODEL);
    let first = step(&provider, &req);
    advance(&mut req, &["glob"]);
    let previous = step(&provider, &req);

    let mut title = req.clone();
    title.system_prompt = "give this conversation a title".into();
    title.tools.clear();
    title.messages.truncate(1);
    let (url, _, mut body) = provider.prepare(&title, false).unwrap();
    let original = body.clone();
    assert!(provider
        .stage_tool_additions(&url, &title, &mut body)
        .is_none());
    assert_eq!(body, original);
    assert!(body
        .get("tools")
        .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)));

    advance(&mut req, &["grep"]);
    let next = step(&provider, &req);
    assert_eq!(next["tools"], first["tools"]);
    assert_eq!(next["input"][3], previous["input"][3]);
    assert_eq!(next["input"][6]["tools"][0]["name"], "grep");
}
