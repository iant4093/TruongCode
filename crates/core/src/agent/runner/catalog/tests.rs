use super::*;
use crate::agent::call::CallArguments;
use crate::{Message, MessagePart};
use uuid::Uuid;

fn model(window: u32) -> ModelSpec {
    serde_json::from_value(
        json!({"id":"short","provider":"test","context_window":window,"max_output":1024}),
    )
    .unwrap()
}

fn request() -> CompletionRequest {
    let mut names: Vec<_> = COMMON.iter().map(|s| s.to_string()).collect();
    names.extend((0..48).map(|n| format!("other_{n:02}")));
    CompletionRequest {
        model_id: "short".into(),
        system_prompt: "base rules".repeat(80),
        max_tokens: 1024,
        messages: vec![Message::new(
            Uuid::new_v4(),
            Role::User,
            vec![MessagePart::text("look at project")],
            0,
        )],
        tools: names
            .iter()
            .map(|name| ToolDefinition::new(name, "help ".repeat(90), json!({"type":"object"})))
            .collect(),
        reasoning_effort: None,
        temperature: None,
        prompt_cache_breakpoints: vec![],
    }
}

fn result(call_id: &str, name: &str) -> CallOutcome {
    CallOutcome {
        call_id: call_id.into(),
        name: name.into(),
        output: String::new(),
        is_error: false,
        truncated: false,
        diff: None,
        images: vec![],
        recordings: vec![],
        documents: vec![],
        cancelled: false,
        exit_code: None,
    }
}

#[test]
fn bounded_selector_is_read_only_paged_and_does_not_grant_unknown_tools() {
    let mut req = request();
    let mut state = Selection::default();
    let menu = state.project(&model(4096), &mut req).unwrap();
    assert!(menu.is_read_only() && menu.permission_action().is_none());
    let names: Vec<_> = req.tools.iter().map(|t| t.name.as_str()).collect();
    for key in ["read", "edit", "bash", NAME] {
        assert!(names.contains(&key));
    }
    assert!(!names.contains(&"other_47"));
    assert!(budget::ContextEstimate::header(&req).total() < 3072);
    let list = menu.reply(json!({"query":"OTHer"})).unwrap();
    assert!(list.content.contains("other_00") && list.content.contains("offset 12"));
    assert!(!list.content.contains("other_12"));
    let next = menu.reply(json!({"query":"other","offset":12})).unwrap();
    assert!(next.content.contains("other_12") && !next.content.contains("other_11"));
    for invalid in [
        json!({"names":["fake"]}),
        json!({"names":["read","read"]}),
        json!({"names":["read"],"args":{}}),
        json!({"names":[NAME]}),
        json!({"query":"read","names":["read"]}),
        json!({"names":["read","list","grep","other_00","other_01","other_02"]}),
        json!({"offset":10000}),
        json!({"query":"bad\nname"}),
        json!(["read"]),
    ] {
        assert!(menu.reply(invalid.clone()).is_err(), "{invalid}");
    }
    let mut bigger = request();
    bigger.tools.last_mut().unwrap().description = "x".repeat(40000);
    let menu = state.project(&model(4096), &mut bigger).unwrap();
    assert!(menu.reply(json!({"names":["other_47"]})).is_err());
}

#[test]
fn only_live_successful_calls_can_request_the_next_definition() {
    let mut state = Selection::default();
    let mut req = request();
    let catalog = state.project(&model(4096), &mut req).unwrap();
    let calls: Vec<_> = ["other_45", "other_46", "other_47"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| ParsedCall {
            call_id: format!("id{i}"),
            name: NAME.into(),
            arguments: CallArguments::Parsed(json!({"names":[name]})),
        })
        .collect();
    let mut receipts = vec![
        result("id0", NAME),
        result("id1", NAME),
        result("id2", NAME),
    ];
    receipts[0].cancelled = true;
    receipts[1].is_error = true;
    receipts[2].call_id = "mismatch".into();
    state.observe(&catalog, &calls, &receipts);
    assert!(state.names.is_empty());
    receipts[0].cancelled = false;
    receipts[1].is_error = false;
    state.observe(&catalog, &calls, &receipts);
    assert_eq!(state.names, ["other_46"]);
    let mut next = request();
    let original = next.tools.clone();
    state.project(&model(4096), &mut next).unwrap();
    assert!(next
        .tools
        .iter()
        .any(|d| d == &original[original.len() - 2]));
    let mut no_longer_allowed = request();
    no_longer_allowed.tools.retain(|d| d.name != "other_46");
    let current = state.project(&model(4096), &mut no_longer_allowed).unwrap();
    assert!(!no_longer_allowed.tools.iter().any(|d| d.name == "other_46"));
    assert!(current.reply(json!({"names":["other_46"]})).is_err());
}

#[test]
fn no_selector_for_a_full_fitting_inventory_or_a_custom_collision() {
    let mut state = Selection::default();
    for count in [0, 1, 4] {
        let mut req = request();
        req.tools.truncate(count);
        let before = req.tools.clone();
        assert!(state.project(&model(4096), &mut req).is_none());
        assert_eq!(req.tools, before);
    }
    for name in [NAME, "foreign name"] {
        let mut req = request();
        req.tools[0].name = name.into();
        let before = req.tools.clone();
        assert!(state.project(&model(4096), &mut req).is_none());
        assert_eq!(req.tools, before);
    }
}

#[test]
fn signed_requests_remain_intact_and_changing_modes_discards_live_selection() {
    let mut state = Selection::default();
    state.set_mode(AgentMode::Build);
    state.names.push("other_47".to_owned());
    state.set_mode(AgentMode::Build);
    assert_eq!(state.names, ["other_47"]);
    state.set_mode(AgentMode::Plan);
    state.set_mode(AgentMode::Build);
    assert!(state.names.is_empty());
    let mut req = request();
    req.messages.push(Message::new(
        Uuid::new_v4(),
        Role::Assistant,
        vec![MessagePart::Reasoning {
            text: "thought".into(),
            signature: Some("signature".into()),
        }],
        0,
    ));
    let before = req.tools.clone();
    assert!(state.project(&model(4096), &mut req).is_none());
    assert_eq!(req.tools, before);
}

#[test]
fn the_last_slot_prefers_an_executable_tool_to_an_unusable_menu() {
    let mut state = Selection::default();
    let fit = |room: u64| {
        let mut req = request();
        let prompt = budget::messages(&req.messages);
        let instructions = 4096 - room - prompt - 48 - 512;
        req.system_prompt = "a".repeat(instructions as usize * 4);
        req
    };
    let read = cost(&request().tools[0]);
    let mut req = fit(read);
    state.project(&model(4096), &mut req).unwrap();
    assert_eq!(
        req.tools
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["read"]
    );

    let mut choice = fit(250);
    state.names.push("other_47".into());
    state.project(&model(4096), &mut choice).unwrap();
    assert!(choice.tools.iter().any(|d| d.name == "other_47"));
    state.names.clear();

    let mut none = fit(20);
    state.project(&model(4096), &mut none).unwrap();
    assert!(none.tools.is_empty());

    let mut middle = fit(710);
    let menu = state.project(&model(4096), &mut middle).unwrap();
    assert!(middle.tools.iter().any(|d| d.name == NAME));
    assert!(middle.tools.iter().any(|d| d.name == "read"));
    assert!(menu.reply(json!({"names":["read"]})).is_ok());
    assert!(menu.released(&middle.tools, 0) == 0);
}

#[test]
fn large_windows_project_only_when_the_inventory_itself_crowds_out_the_reply() {
    let mut state = Selection::default();
    for limit in [32_769, 65_536, 128_000] {
        let route = model(limit);
        let mut ongoing = request();
        ongoing.messages[0]
            .parts
            .push(MessagePart::text("x".repeat(limit as usize * 4)));
        let before = ongoing.tools.clone();
        assert!(state.project(&route, &mut ongoing).is_none());
        assert_eq!(ongoing.tools, before);

        let mut overloaded = request();
        overloaded.tools[0].parameters =
            json!({"type":"object","description":"schema".repeat(limit as usize)});
        let mut signed = overloaded.clone();
        signed.messages.push(Message::new(
            signed.messages[0].session_id,
            Role::Assistant,
            vec![MessagePart::Reasoning {
                text: "previous thought".into(),
                signature: Some("retained".into()),
            }],
            0,
        ));
        assert!(state.project(&route, &mut signed).is_none());
        assert_eq!(signed.tools, overloaded.tools);
        let menu = state.project(&route, &mut overloaded).unwrap();
        assert!(overloaded.tools.iter().any(|t| t.name == NAME));
        assert!(overloaded.tools.iter().any(|t| t.name == "grep"));
        assert!(!overloaded.tools.iter().any(|t| t.name == "read"));
        assert!(menu.reply(json!({"names":["read"]})).is_err());
        assert!(budget::ContextEstimate::header(&overloaded).total() + 1024 < u64::from(limit));
    }
}
