use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_selectors_keep_the_primary_and_native_child_efforts_separate() {
    for (choice, budget) in [("default", None), ("low", Some(2048))] {
        let provider = MockProvider::start(vec![
            ScriptedTurn::new(named_subagent_tool_turn("helper", "inspect")),
            ScriptedTurn::new(text_turn("HELPER_CHILD_MARKER")),
            ScriptedTurn::new(text_turn("PARENT_RELAY HELPER_CHILD_MARKER")),
        ])
        .await;
        let fixture = WorkspaceFixture::new(&provider.base_url);
        enable_reasoning_catalog(&fixture, &provider.base_url);
        seed_subagent_global_config(&fixture, None);
        write_custom_agent(&fixture, "coach",
            "---\nmode: primary\nmodel: anthropic/test-model#medium\ntools: read, subagent\n---\nCOACH_PRIMARY_PROMPT\n");
        write_custom_agent(&fixture, "helper", &format!(
            "---\nmode: all\nmodel: anthropic/cheap-model#{choice}\ntools: read\n---\nHELPER_CHILD_PROMPT\n"
        ));
        let (runtime, sink) = start_runtime(&fixture).await;
        let owner = runtime.new_session().await.unwrap().session.id;
        let current = runtime.set_agent("coach").await.unwrap();
        assert_eq!(
            current.reasoning_effort,
            Some(opencode_core::ReasoningEffort::Medium)
        );
        assert_eq!(current.model_id, TEST_MODEL);
        assert!(
            !current.warnings.iter().any(|s| s.contains("Custom agent")),
            "{:?}",
            current.warnings
        );
        runtime.send_prompt("delegate to the helper").await.unwrap();
        let finished = wait_for_turn_finished(&sink, owner, EVENT_TIMEOUT).await;
        assert!(matches!(
            finished,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        ));
        let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
        assert_eq!(
            idle.reasoning_effort,
            Some(opencode_core::ReasoningEffort::Medium)
        );
        assert!(assistant_prose(&idle.messages).ends_with("PARENT_RELAY HELPER_CHILD_MARKER"));
        let requests = non_title_requests(&provider);
        assert_eq!(requests.len(), 3);
        for (request, (model, expected)) in requests.iter().zip([
            (TEST_MODEL, Some(4096)),
            (CHEAP_MODEL, budget),
            (TEST_MODEL, Some(4096)),
        ]) {
            let json: Value = serde_json::from_str(request).unwrap();
            assert_eq!(json["model"], model);
            assert_eq!(
                json["thinking"]["budget_tokens"].as_u64(),
                expected,
                "{model} {choice}"
            );
            if expected.is_none() {
                assert!(json.get("thinking").is_none());
            }
        }
        assert!(request_system_text(&requests[1]).contains("HELPER_CHILD_PROMPT"));
        let ordinary = runtime.set_agent("build").await.unwrap();
        assert_eq!(
            ordinary.reasoning_effort,
            Some(opencode_core::ReasoningEffort::High)
        );
        runtime.shutdown().await;
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_selectors_refuse_an_invalid_effort_instead_of_promising_a_fallback() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\nmode: primary\nmodel: anthropic/test-model#nonexistent\n---\nInspect.\n",
    );
    let (runtime, _sink) = start_runtime(&fixture).await;
    runtime.new_session().await.unwrap();
    let current = runtime.bootstrap().await.unwrap();
    assert!(
        current
            .warnings
            .iter()
            .any(|s| s.contains("coach") && s.contains("invalid or ambiguous")),
        "{:?}",
        current.warnings
    );
    assert!(!current
        .warnings
        .iter()
        .any(|s| s.contains("using Automatic")));
    assert!(runtime.set_agent("coach").await.is_err());
    let after = runtime.bootstrap().await.unwrap();
    assert_eq!(after.agent, "build");
    assert!(after.messages.is_empty());
    assert!(non_title_requests(&provider).is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}
