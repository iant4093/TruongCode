use super::*;
use crate::{ProviderReplay, ToolDefinition};
use serde_json::json;
use uuid::Uuid;

fn model(n: u32) -> ModelSpec {
    serde_json::from_value(
        json!({"id":"local","provider":"custom","context_window":n,"max_output":1024}),
    )
    .unwrap()
}

fn input(output: &str, report: bool) -> CompletionRequest {
    let id = Uuid::new_v4();
    let mut parts = vec![MessagePart::tool_call(
        "one",
        "read",
        json!({"path":"file.txt"}),
    )];
    if report {
        parts.push(MessagePart::step_meta("local", 3050, 100, 0, 0, 0.0));
    }
    CompletionRequest {
        model_id: "local".into(),
        system_prompt: "rules\n".repeat(200),
        temperature: None,
        messages: vec![
            Message::new(id, Role::User, vec![MessagePart::text("read file.txt")], 1),
            Message::new(id, Role::Assistant, parts, 2),
            Message::new(
                id,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "one", "read", output, false, false,
                )],
                3,
            ),
        ],
        tools: vec![ToolDefinition::new("read", "help".repeat(2100), json!({}))],
        reasoning_effort: None,
        max_tokens: 1024,
        prompt_cache_breakpoints: vec![],
    }
}

fn result(input: &CompletionRequest, index: usize) -> &str {
    let MessagePart::ToolResult {
        output,
        truncated: true,
        cancelled: false,
        call_id,
        ..
    } = &input.messages[index].parts[0]
    else {
        panic!("expected shortened tool result")
    };
    assert_eq!(call_id, "one");
    output
}

#[test]
fn long_observations_fit_measured_and_unmetered_steps_with_untouched_history() {
    let body = format!("START {} END", "📐方向α\\n".repeat(3050));
    for measured in [false, true] {
        let mut req = input(&body, measured);
        let history = req.messages.clone();
        let rules = req.system_prompt.clone();
        let tools = req.tools.clone();
        let selected = model(4096);
        assert!(reserve_reply(
            &mut req,
            &selected,
            RouteBudget::new("openai_compat", None),
            &history,
            None
        ));
        let projected = result(&req, 2);
        assert!(
            projected.starts_with("START ")
                && projected.ends_with(" END")
                && projected.contains(NOTICE)
        );
        assert_eq!(&req.messages[..2], &history[..2]);
        assert_eq!(history, input_from(&body, &history));
        assert_eq!(req.tools, tools);
        assert_eq!(req.system_prompt, rules);
        let mut estimate = crate::agent::ContextEstimate::default();
        super::super::fit_step(
            &mut req,
            &selected,
            RouteBudget::new("openai_compat", None),
            &history,
            None,
            Uuid::new_v4(),
            Some(&mut estimate),
        );
        assert!(req.max_tokens >= 512);
        assert!(estimate.total() + u64::from(req.max_tokens) <= 4096);
        assert!(!reserve_reply(
            &mut req,
            &selected,
            RouteBudget::new("openai_compat", None),
            &history,
            None
        ));
    }
}

fn input_from(body: &str, history: &[Message]) -> Vec<Message> {
    let mut rows = history.to_vec();
    rows[2].parts[0] = MessagePart::tool_result("one", "read", body, false, false);
    rows
}

#[test]
fn preserve_a_directory_prefix_and_exactly_one_reference_when_paging() {
    let rules = format!(
        "[Directory guidance aa]\n{}\n{END_GUIDANCE}",
        "rule!".repeat(120)
    );
    let handle="... [output truncated: 999 lines, 100000 bytes; read output://12345678-1234-4234-8234-123456789abc with offset and limit for more] ...";
    for head in [60, 124, 2200, 9000] {
        let mut output = format!(
            "{}{}\n{}\n{} done",
            rules,
            "a".repeat(head),
            handle,
            "λ".repeat(10000 - head)
        );
        assert!(excerpt(&mut output, 50000, true) > 0);
        assert!(output.starts_with(&rules));
        assert_eq!(output.matches(handle).count(), 1);
        assert_eq!(output.matches("output://").count(), 1);
        assert!(output.ends_with(" done"));
    }
    let mut incomplete = rules.replace(END_GUIDANCE, "");
    assert_eq!(excerpt(&mut incomplete, 100, false), 0);
}

#[test]
fn prior_clipped_results_are_refitted_when_history_is_reloaded_after_a_measurement() {
    let mut req = input(&"x".repeat(32000), false);
    let id = req.messages[0].session_id;
    req.messages.push(Message::new(
        id,
        Role::Assistant,
        vec![
            MessagePart::tool_call("two", "grep", json!({})),
            MessagePart::step_meta("local", 3090, 100, 0, 0, 0.0),
        ],
        4,
    ));
    req.messages.push(Message::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "two",
            "grep",
            "short result",
            false,
            false,
        )],
        5,
    ));
    let history = req.messages.clone();
    assert!(reserve_reply(
        &mut req,
        &model(4096),
        RouteBudget::new("openai_compat", None),
        &history,
        None
    ));
    assert!(result(&req, 2).len() < 32000);
    assert_eq!(req.messages[3..], history[3..]);
    assert!(header_tokens(&req) + messages(&req.messages) <= 3584);
}

#[test]
fn signed_media_custom_controls_and_large_models_retain_the_original_request() {
    let mut req = input(&"x".repeat(32000), false);
    for (n, adapter) in [
        (0, "openai_compat"),
        (12289, "openai_compat"),
        (4096, "anthropic"),
    ] {
        assert!(!reserve_reply(
            &mut req,
            &model(n),
            RouteBudget::new(adapter, None),
            &[],
            None
        ));
    }
    for part in [
        MessagePart::ProviderReplay(ProviderReplay {
            provider: "openai_responses".into(),
            data: json!({}),
        }),
        MessagePart::reasoning("private", Some("signature".into())),
        MessagePart::image("image/png", "opaque", None),
    ] {
        req.messages[1].parts.push(part);
        let before = req.messages.clone();
        assert!(!reserve_reply(
            &mut req,
            &model(4096),
            RouteBudget::new("openai_compat", None),
            &[],
            None
        ));
        assert_eq!(req.messages, before);
        req.messages[1].parts.pop();
    }
    for name in [
        "request_secret",
        "skill",
        "subagent",
        "session_control",
        "write",
        "custom",
    ] {
        req.messages[2].parts[0] =
            MessagePart::tool_result("one", name, "z".repeat(32000), false, false);
        assert!(!reserve_reply(
            &mut req,
            &model(4096),
            RouteBudget::new("openai_compat", None),
            &[],
            None
        ));
    }
    req.messages[2].parts[0] = MessagePart::cancelled_tool_result("one", "read", "z".repeat(32000));
    assert!(!reserve_reply(
        &mut req,
        &model(4096),
        RouteBudget::new("openai_compat", None),
        &[],
        None
    ));
}
