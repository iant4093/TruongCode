use super::*;
use opencode_core::TokenUsage;

fn step(session: Uuid, id: Uuid, model: &str, counts: [u32; 4], cost: f64) -> AgentEvent {
    let [input_tokens, output_tokens, cache_read_tokens, cache_write_tokens] = counts;
    AgentEvent::StepFinished {
        session_id: session,
        message_id: id,
        step: 1,
        model_id: model.to_owned(),
        usage: TokenUsage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
        },
        cost_usd: cost,
    }
}

fn stored(session: Uuid, counts: [u32; 4], cost: f64) -> Message {
    let [input, output, read, write] = counts;
    Message::new(
        session,
        Role::Assistant,
        vec![MessagePart::step_meta(
            "test-model",
            input,
            output,
            read,
            write,
            cost,
        )],
        opencode_core::now_millis(),
    )
}

fn notice(host: &Host) -> &str {
    let Some(TranscriptEntry::Notice { text, .. }) = host.state.transcript.last() else {
        panic!("expected status")
    };
    text
}

#[tokio::test]
async fn status_tracks_the_last_request_and_separate_session_costs_without_sending() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    assert!(host.state.meter().is_none());
    assert!(host.state.usage_details().contains("no measured step yet"));
    let first = step(
        session,
        Uuid::new_v4(),
        "test-model",
        [10000, 5000, 4000, 1000],
        0.02,
    );
    let second = step(
        session,
        Uuid::new_v4(),
        "test-model",
        [10000, 10000, 30000, 10000],
        0.04,
    );
    host.handle_agent_event(first.clone());
    host.handle_agent_event(second);
    host.handle_agent_event(first);
    host.handle_agent_event(step(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "test-model",
        [500, 500, 0, 0],
        99.0,
    ));
    let screen = rendered_screen(&host.state);
    for item in ["ctx 30%", "60% cached", "tok 80.0k", "$0.0600"] {
        assert!(screen.contains(item), "{item}");
    }
    let budget = host.runner.compaction_budget().unwrap();
    for cmd in ["/status", "/usage"] {
        submit_draft(&mut host, cmd).await;
        let text = notice(&host);
        for item in [
            "Last context · 60000 tokens · 30% of 200000 model tokens",
            "Last step · 50000 prompt · 10000 out · $0.04000",
            "Prompt cache · 30000 read · 10000 written · 60% cached",
            "Session usage · 2 steps · 65000 prompt · 15000 out · $0.06000",
            "Recorded cache · 34000 read · 11000 written",
        ] {
            assert!(text.contains(item), "{item} absent in {text}");
        }
        assert!(text.contains(&format!(
            "{} token trigger · {} token budget",
            budget.trigger_tokens, budget.window
        )));
        assert!(!text.contains("tui-test-key") && !text.contains(&host.runtime.workspace_key));
    }
    assert!(host
        .runtime
        .repository
        .load_messages(session)
        .unwrap()
        .is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn model_changes_clear_context_and_openai_cache_subsets_are_counted_once() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let path = fixture._root.path().join("models.toml");
    let mut catalog = std::fs::read_to_string(&path).unwrap();
    catalog.push_str(&format!(
        r#"
[[providers]]
id = "example"
kind = "openai_compat"
base_url = "{}"
api_key_env = "TRUONGCODE_TUI_TEST_USAGE_KEY"
[[models]]
id = "test-open"
provider = "example"
context_window = 10000
max_output = 1000
supports_caching = true
"#,
        endpoint.base_url
    ));
    std::fs::write(path, catalog).unwrap();
    fixture
        .paths
        .auth_store()
        .save_api_key("example", "usage-test-key")
        .unwrap();
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-model",
        [100, 10, 20, 10],
        0.01,
    ));
    assert_eq!(host.state.total_tokens(), 140);
    host.switch_model("test-open".into(), true).await;
    assert_eq!(host.state.displayed_model(), "test-open");
    assert!(host.state.meter().is_none());
    assert!(host
        .state
        .usage_details()
        .contains("waiting for usage on this model"));
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-open",
        [1000, 100, 500, 100],
        0.03,
    ));
    assert_eq!(host.state.total_tokens(), 1240);
    assert_eq!(host.state.meter().unwrap().context, "11%");
    assert_eq!(host.state.meter().unwrap().cache.as_deref(), Some("50%"));
    assert!(host
        .state
        .usage_details()
        .contains("Last context · 1100 tokens"));
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-open",
        [0, 100, 600, 400],
        0.04,
    ));
    assert_eq!(host.state.total_tokens(), 2340);
    assert_eq!(host.state.meter().unwrap().cache.as_deref(), Some("60%"));
    // Malformed cache statistics do not inflate the prompt or yield a rate over 100%.
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-open",
        [10, 5, 100, 100],
        0.0,
    ));
    assert_eq!(host.state.total_tokens(), 2355);
    assert!(host.state.meter().unwrap().cache.is_none());
    // A reload must normalize each historical model independently, even
    // though both providers were used within a single conversation.
    let mut replay = vec![stored(session, [100, 10, 20, 10], 0.01)];
    for [input, output, read, write] in
        [[1000, 100, 500, 100], [0, 100, 600, 400], [10, 5, 100, 100]]
    {
        replay.push(Message::new(
            session,
            Role::Assistant,
            vec![MessagePart::step_meta(
                "test-open",
                input,
                output,
                read,
                write,
                0.0,
            )],
            opencode_core::now_millis(),
        ));
    }
    let row = host
        .runtime
        .repository
        .get_session(session)
        .unwrap()
        .unwrap();
    host.activate_session(row, &replay).await;
    assert_eq!(host.state.total_tokens(), 2355);
    assert!(host
        .state
        .usage_details()
        .contains("Last context · 15 tokens"));
    host.switch_model("test-model".into(), true).await;
    assert!(host.state.meter().is_none());
    assert_eq!(host.state.total_tokens(), 2355);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn saved_metadata_compaction_and_duplicate_delivery_preserve_the_correct_scope() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let row = saved_session(&host, "Saved", None);
    let report = stored(row.id, [40, 10, 25, 25], 0.03);
    let boundary = report.id;
    let mut forged = stored(row.id, [999, 999, 999, 999], 99.0);
    forged.role = Role::User;
    let marker = Message::new(
        row.id,
        Role::User,
        vec![MessagePart::compaction("private-summary", boundary)],
        opencode_core::now_millis(),
    );
    for message in [&report, &forged, &marker] {
        host.runtime.repository.save_message(message).unwrap();
    }
    let saved = host.runtime.repository.load_messages(row.id).unwrap();
    host.activate_session(row.clone(), &saved).await;
    assert_eq!(host.state.tokens.steps, 1);
    assert_eq!(host.state.total_tokens(), 100);
    assert!(host.state.meter().is_none());
    let info = host.state.usage_details();
    assert!(
        info.contains("waiting for usage after compaction") && !info.contains("private-summary")
    );
    host.handle_agent_event(step(row.id, boundary, "test-model", [40, 10, 25, 25], 0.03));
    assert!(host.state.meter().is_none());
    let next = stored(row.id, [60, 10, 20, 10], 0.02);
    host.runtime.repository.save_message(&next).unwrap();
    let restored = host.runtime.repository.load_messages(row.id).unwrap();
    host.activate_session(row.clone(), &restored).await;
    assert_eq!(host.state.total_tokens(), 200);
    assert_eq!(host.state.tokens.steps, 2);
    assert!(host
        .state
        .usage_details()
        .contains("Last context · 100 tokens"));
    host.handle_agent_event(AgentEvent::ContextCompacted {
        session_id: row.id,
        compacted_up_to_message_id: boundary,
        summary: "duplicate".into(),
    });
    assert!(host.state.meter().is_some());
    host.handle_agent_event(AgentEvent::ContextCompacted {
        session_id: row.id,
        compacted_up_to_message_id: next.id,
        summary: "new".into(),
    });
    assert!(host.state.meter().is_none());
    assert_eq!(host.state.tokens.steps, 2);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn interrupted_usage_recovers_only_the_exact_saved_assistant_without_exposing_content() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let mut saved = stored(host.session_id, [8000, 1000, 900, 100], 0.016);
    saved
        .parts
        .insert(0, MessagePart::text("private interruption"));
    host.runtime.repository.save_message(&saved).unwrap();
    let mut outcome = TurnOutcome {
        session_id: Uuid::new_v4(),
        steps: 1,
        reason: TurnStopReason::Cancelled,
        final_message_id: Some(saved.id),
        final_text: None,
    };
    host.recover_usage(&outcome);
    assert_eq!(host.state.total_tokens(), 0);
    outcome.session_id = host.session_id;
    host.recover_usage(&outcome);
    host.recover_usage(&outcome);
    assert_eq!(host.state.total_tokens(), 10000);
    assert_eq!(host.state.meter().unwrap().context, "5%");
    host.show_status();
    assert!(!rendered_screen(&host.state).contains("private interruption"));
    host.missed_events(3);
    assert!(host.state.meter().is_none());
    assert!(host
        .state
        .usage_details()
        .contains("Recorded usage · incomplete"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn manual_budget_mini_workers_zero_usage_and_invalid_cost_never_reuse_a_full_reading() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    fixture.write_global_config("auto_compaction = false\n");
    let mut host = test_host(&fixture).await;
    let row = saved_session(&host, "Partial", None);
    host.state.mini_replay = Some(1);
    host.activate_session(
        row.clone(),
        &[
            stored(row.id, [600, 100, 200, 100], 0.50),
            stored(row.id, [200, 0, 0, 0], 0.01),
        ],
    )
    .await;
    assert_eq!(host.state.total_tokens(), 200);
    assert!(host
        .state
        .usage_details()
        .contains("Displayed usage · 1 step"));
    assert!(host.state.usage_details().contains("Auto-compact off"));
    let frame = rendered_screen(&host.state);
    assert!(frame.contains("ctx <1%") && !frame.contains("$0.0100") && !frame.contains("tok 200"));
    host.handle_agent_event(step(
        row.id,
        Uuid::new_v4(),
        "test-model",
        [0, 0, 0, 0],
        f64::NAN,
    ));
    assert!(host.state.meter().is_none());
    let details = host.state.usage_details();
    assert!(details.contains("provider did not report prompt usage"));
    assert!(details.contains("cost unavailable") && !details.contains("NaN"));
    host.state.mini_replay = None;
    let worker = saved_session(&host, "Worker", Some(row.id));
    host.activate_session(worker.clone(), &[stored(worker.id, [100, 0, 0, 0], 0.02)])
        .await;
    host.handle_agent_event(step(
        row.id,
        Uuid::new_v4(),
        "test-model",
        [5000, 0, 0, 0],
        1.50,
    ));
    assert_eq!(host.state.total_tokens(), 100);
    assert!(host.state.meter().is_none());
    host.show_status();
    assert!(notice(&host).contains("worker transcript"));
    assert!(!notice(&host).contains("Auto-compact"));
    host.new_session();
    assert_eq!(host.state.tokens.steps, 0);
    assert!(host.state.meter().is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn mini_queue_has_one_summary_per_job_and_never_sends_or_replays_them() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = Some(0);
    host.options.mini_replay = Some(0);
    host.rename_session(host.session_id, "Named".into());
    submit_draft(&mut host, "first mini request").await;
    queue_text(&mut host, "second mini request").await;
    next_turn(&mut host).await;
    next_turn(&mut host).await;
    assert!(host.state.mini_turn.is_none());
    let screen = rendered_screen(&host.state);
    assert_eq!(screen.matches("1 step").count(), 2, "{screen}");
    assert_eq!(screen.matches("17 tok").count(), 2, "{screen}");
    assert!(!screen.contains("Turn complete"));
    let rows = host
        .state
        .transcript
        .iter()
        .filter(|entry| matches!(entry, TranscriptEntry::TurnSummary(_)))
        .count();
    assert_eq!(rows, 2);
    let requests = endpoint.turn_requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1].contains("first mini request") && requests[1].contains("second mini request")
    );
    assert!(!requests[1].contains("17 tok"));
    let saved = host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap();
    assert!(!serde_json::to_string(&saved).unwrap().contains("17 tok"));
    let mut replay = AppState::new(&host.runtime.workspace_root);
    replay.mini_replay = Some(200);
    replay.load_messages(&saved);
    assert!(!replay
        .transcript
        .iter()
        .any(|entry| matches!(entry, TranscriptEntry::TurnSummary(_))));
    endpoint.shutdown();
}
