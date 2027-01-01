use super::super::{AnthropicConfig, WireOutputConfig, UPDATES_BETA};
use super::*;
use crate::tool_updates::tests::{advance, request, tool};
use opencode_core::{MessagePart, Role};
use serde_json::{json, Value};

const MODEL: &str = "claude-opus-5-6";
const BASE: &str = "https://api.anthropic.com";

fn native() -> AnthropicProvider {
    AnthropicProvider::new(AnthropicConfig::new(BASE, "local")).with_provider_id("anthropic")
}

fn send(provider: &AnthropicProvider, req: &CompletionRequest) -> PreparedRequest {
    let (mut prepared, _) = provider.prepare(req, false).unwrap();
    let plan = provider.stage_tool_additions(req, &mut prepared).unwrap();
    provider.tool_history.accepted(plan);
    prepared
}

fn encode(prepared: &PreparedRequest) -> Value {
    serde_json::from_slice(&prepared.encode().unwrap()).unwrap()
}

#[test]
fn expanding_catalog_replays_each_group_in_place_and_retains_cache_controls() {
    let provider = native();
    let mut req = request(MODEL);
    req.prompt_cache_breakpoints = vec![
        PromptCacheBreakpoint::SystemPrompt,
        PromptCacheBreakpoint::Tool { index: 0 },
    ];
    let initial = send(&provider, &req);
    assert!(initial.betas().is_none());
    let prefix = encode(&initial);
    advance(&mut req, &["glob", "grep"]);
    req.prompt_cache_breakpoints[1] = PromptCacheBreakpoint::Tool { index: 2 };
    let mut added = send(&provider, &req);
    assert!(added.private);
    assert_eq!(added.betas().as_deref(), Some(INLINE_BETA));
    added.beta_header = Some(UPDATES_BETA);
    assert_eq!(
        added.betas().unwrap(),
        format!("{UPDATES_BETA},{INLINE_BETA}")
    );
    let first = encode(&added);
    assert_eq!(first["system"], prefix["system"]);
    assert_eq!(first["tools"], prefix["tools"]);
    assert_eq!(first["messages"][0], prefix["messages"][0]);
    assert_eq!(first["messages"][3]["role"], "system");
    assert_eq!(
        first["messages"][3]["content"][0],
        json!({
            "type":"tool_addition","tool":{"type":"tool_definition","definition":{
                "name":"glob","description":"Use glob","input_schema":req.tools[1].parameters
            }}
        })
    );
    advance(&mut req, &["lookup"]);
    req.prompt_cache_breakpoints[1] = PromptCacheBreakpoint::Tool { index: 3 };
    let next = encode(&send(&provider, &req));
    assert_eq!(next["tools"], prefix["tools"]);
    assert_eq!(
        &next["messages"].as_array().unwrap()[..4],
        first["messages"].as_array().unwrap()
    );
    assert_eq!(next["messages"][6]["role"], "system");
    let mut folded = next["tools"].as_array().unwrap().clone();
    folded[0].as_object_mut().unwrap().remove("cache_control");
    for entry in next["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "system")
    {
        for change in entry["content"].as_array().unwrap() {
            folded.push(change["tool"]["definition"].clone());
        }
    }
    let expected = req
        .tools
        .iter()
        .map(|t| json!({"name":t.name,"description":t.description,"input_schema":t.parameters}))
        .collect::<Vec<_>>();
    assert_eq!(folded, expected);
    assert_eq!(encode(&send(&provider, &req)), next);

    req.tools.remove(1);
    advance(&mut req, &[]);
    req.prompt_cache_breakpoints[1] = PromptCacheBreakpoint::Tool { index: 2 };
    let reset = send(&provider, &req);
    assert!(reset.betas().is_none());
    assert_eq!(
        encode(&reset),
        encode(&provider.prepare(&req, false).unwrap().0)
    );
}

#[test]
fn a_result_is_a_valid_boundary_and_an_unplaceable_update_leaves_the_body_alone() {
    let provider = native();
    let mut req = request(MODEL);
    send(&provider, &req);
    advance(&mut req, &["more"]);
    req.messages[1].parts = vec![MessagePart::tool_call("call_1", "read", json!({}))];
    req.messages[2].role = Role::Tool;
    req.messages[2].parts = vec![MessagePart::tool_result(
        "call_1", "read", "ok", false, false,
    )];
    let response = encode(&send(&provider, &req));
    assert_eq!(response["messages"][2]["content"][0]["type"], "tool_result");
    assert_eq!(
        response["messages"][3]["content"][0]["type"],
        "tool_addition"
    );

    advance(&mut req, &["list"]);
    let (mut prepared, _) = provider.prepare(&req, false).unwrap();
    prepared.body.messages[3].role = "user";
    let original = encode(&prepared);
    assert!(provider.stage_tool_additions(&req, &mut prepared).is_none());
    assert_eq!(encode(&prepared), original);
}

#[test]
fn gateways_other_models_custom_breakpoints_and_formats_keep_normal_requests() {
    for (base, id, model) in [
        ("https://api.anthropic.com/proxy", "anthropic", MODEL),
        (BASE, "gateway", MODEL),
        (BASE, "anthropic", "claude-sonnet-4-5"),
        (BASE, "anthropic", "claude-opus-5-6-local"),
    ] {
        let provider =
            AnthropicProvider::new(AnthropicConfig::new(base, "local")).with_provider_id(id);
        let req = request(model);
        let mut ordinary = provider.prepare(&req, false).unwrap().0;
        assert!(provider.stage_tool_additions(&req, &mut ordinary).is_none());
        assert!(ordinary.betas().is_none());
    }
    let provider = native();
    let mut req = request(MODEL);
    req.tools.push(tool("glob"));
    req.prompt_cache_breakpoints = vec![PromptCacheBreakpoint::Tool { index: 0 }];
    let mut prepared = provider.prepare(&req, false).unwrap().0;
    assert!(provider.stage_tool_additions(&req, &mut prepared).is_none());
    req.prompt_cache_breakpoints.clear();
    let mut prepared = provider.prepare(&req, false).unwrap().0;
    prepared.body.output_config = Some(WireOutputConfig {
        effort: None,
        format: Some(json!({})),
    });
    assert!(provider.stage_tool_additions(&req, &mut prepared).is_none());
}

#[test]
fn middle_mcp_insertion_keeps_trailing_helpers_and_the_single_cache_marker() {
    let provider = native();
    let mut req = request(MODEL);
    req.tools.push(tool("read_mcp_resource"));
    req.prompt_cache_breakpoints = vec![PromptCacheBreakpoint::Tool { index: 1 }];
    let original = encode(&send(&provider, &req));
    advance(&mut req, &["mcp_last"]);
    req.tools.insert(1, tool("mcp_first"));
    req.prompt_cache_breakpoints[0] = PromptCacheBreakpoint::Tool { index: 3 };
    let second = encode(&send(&provider, &req));
    assert_eq!(second["tools"], original["tools"]);
    let added = &second["messages"][3]["content"];
    assert_eq!(added[0]["tool"]["definition"]["name"], "mcp_first");
    assert_eq!(added[1]["tool"]["definition"]["name"], "mcp_last");
    advance(&mut req, &[]);
    req.tools.insert(1, tool("mcp_earlier"));
    req.prompt_cache_breakpoints[0] = PromptCacheBreakpoint::Tool { index: 4 };
    let final_step = encode(&send(&provider, &req));
    assert_eq!(final_step["tools"], original["tools"]);
    assert_eq!(&final_step["messages"][3]["content"], added);
    assert!(!final_step["messages"].to_string().contains("cache_control"));
    assert_eq!(
        final_step["messages"][6]["content"][0]["tool"]["definition"]["name"],
        "mcp_earlier"
    );
}

#[test]
fn a_separate_tool_free_summary_leaves_the_primary_declarations_unchanged() {
    let provider = native();
    let mut req = request(MODEL);
    let initial = encode(&send(&provider, &req));
    advance(&mut req, &["glob"]);
    let before = encode(&send(&provider, &req));

    let mut summary = req.clone();
    summary.system_prompt = "summarize this history".into();
    summary.tools.clear();
    let mut prepared = provider.prepare(&summary, false).unwrap().0;
    let expected = encode(&prepared);
    assert!(provider
        .stage_tool_additions(&summary, &mut prepared)
        .is_none());
    assert_eq!(encode(&prepared), expected);
    assert!(prepared.body.tools.is_empty());
    assert!(prepared.betas().is_none());

    advance(&mut req, &["grep"]);
    let next = encode(&send(&provider, &req));
    assert_eq!(next["tools"], initial["tools"]);
    assert_eq!(next["messages"][3], before["messages"][3]);
    assert_eq!(
        next["messages"][6]["content"][0]["tool"]["definition"]["name"],
        "grep"
    );
}
