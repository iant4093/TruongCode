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
async fn status_counts_only_trusted_mcp_health_and_keeps_names_out_of_the_transcript() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        &(mcp::entry("private_failing", false) + &mcp::entry("private_connected", true)),
    );
    fixture.write_workspace_file(
        "opencode.toml",
        &(fixture.read_workspace_file("opencode.toml") + &mcp::entry("project_server", true)),
    );
    let mut host = test_host(&fixture).await;
    host.runtime
        .update_mcp_connection(opencode_integrations::mcp::McpServerOutcome::Failed {
            name: "private_failing".into(),
            error: "private_output".into(),
        });
    submit_draft(&mut host, "/status").await;
    let text = notice(&host);
    assert!(
        text.contains("MCP · 1/2 connected · 1 issue · /status mcp"),
        "{text}"
    );
    assert!(
        text.contains("/status history")
            && !text.contains("private_")
            && !text.contains("project_server")
    );
    assert_eq!(host.runtime.mcp.connected_servers(), ["private_connected"]);
    assert!(provider.turn_requests().is_empty());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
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
            "No MCP servers configured · /status mcp",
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
async fn restored_replies_without_receipts_keep_usage_and_cost_subtotals_incomplete() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let row = saved_session(&host, "Restored", None);
    let reply = Message::text(row.id, Role::Assistant, "private reply", 1);
    host.runtime.repository.save_message(&reply).unwrap();
    let saved = host.runtime.repository.load_messages(row.id).unwrap();
    host.activate_session(row.clone(), &saved).await;
    host.state.view.sidebar = true;
    submit_draft(&mut host, "/usage").await;
    let info = notice(&host);
    assert!(info
        .contains("Recorded usage · incomplete · 0 steps · tokens unavailable · cost unavailable"));
    assert!(info.contains("Some replies have no usage report."));
    assert!(
        !info.contains('$') && !info.contains("private reply") && !info.contains("Recorded cache")
    );
    let frame = fork_picker::draw(&mut host, 142, 29);
    let header: String = frame.chars().take(142).collect();
    assert!(header.contains("tok —  cost unavailable"), "{header}");
    assert!(frame.contains("Session usage · incomplete"));
    assert!(frame.contains("Recorded         tok —"));

    let paid = stored(row.id, [10, 2, 3, 1], 0.000001);
    host.runtime.repository.save_message(&paid).unwrap();
    let saved = host.runtime.repository.load_messages(row.id).unwrap();
    host.activate_session(row.clone(), &saved).await;
    submit_draft(&mut host, "/status").await;
    let info = notice(&host);
    assert!(info.contains("Last context · 16 tokens"));
    assert!(info
        .contains("Recorded usage · incomplete · 1 step · 14 prompt · 2 out · <$0.00001 recorded"));
    assert!(!info.contains("≥<") && !info.contains("no token counts"));
    let frame = fork_picker::draw(&mut host, 142, 29);
    assert!(frame.contains("Recorded         tok ≥16"));
    assert!(frame.contains("Tracked cost     <$0.0001 partial"));
    let header: String = frame.chars().take(142).collect();
    assert!(header.contains("tok ≥16  <$0.0001 recorded"), "{header}");
    host.handle_agent_event(step(
        row.id,
        Uuid::new_v4(),
        "test-model",
        [12, 0, 0, 0],
        0.25,
    ));
    assert_eq!(host.state.status_cost(), "≥$0.2500");
    assert_eq!(host.state.meter().unwrap().tokens, 12);
    assert_eq!(host.state.total_tokens(), 28);
    assert!(host.state.usage_details().contains("≥$0.25000"));

    host.new_session();
    assert_eq!(host.state.token_label(), "tok 0");
    assert_eq!(host.state.status_cost(), "$0.0000");
    assert!(!host.state.usage_details().contains("incomplete"));
    assert!(!host.state.usage_details().contains("no usage report"));
}

#[tokio::test]
async fn missing_token_counts_keep_reported_prices_and_later_context_exact() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    host.state.view.sidebar = true;
    let session = host.session_id;
    host.handle_agent_event(step(session, Uuid::new_v4(), "test-model", [0; 4], 0.25));
    submit_draft(&mut host, "/usage").await;
    let info = notice(&host);
    assert!(info.contains("Recorded usage · incomplete · 1 step · tokens unavailable · $0.25000"));
    assert!(info.contains("Some steps have no token counts."));
    assert!(!info.contains("no usage report") && !info.contains("partial cost"));
    assert!(host.state.meter().is_none());
    let frame = fork_picker::draw(&mut host, 142, 29);
    let header: String = frame.chars().take(142).collect();
    assert!(header.contains("tok —  $0.2500"), "{header}");
    assert!(frame.contains("Recorded         tok —"));
    assert!(frame.contains("Tracked cost     $0.2500") && !frame.contains("$0.2500 partial"));

    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-model",
        [50, 0, 0, 0],
        0.125,
    ));
    assert_eq!(host.state.token_label(), "tok ≥50");
    assert_eq!(host.state.status_cost(), "$0.3750");
    assert_eq!(host.state.meter().unwrap().tokens, 50);
    assert!(host
        .state
        .usage_details()
        .contains("2 steps · 50 prompt · 0 out · $0.37500"));
    host.state.mini_replay = Some(2);
    assert!(host
        .state
        .usage_details()
        .contains("Displayed usage · incomplete"));
    host.state.mini_replay = None;
    host.new_session();
    host.handle_agent_event(step(
        host.session_id,
        Uuid::new_v4(),
        "test-model",
        [50, 0, 0, 0],
        0.0,
    ));
    assert_eq!(host.state.token_label(), "tok 50");
    assert_eq!(host.state.status_cost(), "unpriced");
    assert!(!host.state.usage_details().contains("no token counts"));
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

fn measure(host: &mut Host, case: &str) {
    let session = host.session_id;
    let first = Instant::now();
    let when = |ms| first + Duration::from_millis(ms);
    let id = Uuid::new_v4();
    let state = &mut host.state;
    state.busy = true;
    state.turn_finished_seen = false;
    if case == "worker" {
        state.worker_parent = Some(Uuid::new_v4());
    }
    if case != "replay" {
        state.begin_mini_turn(9, &host.runner);
    }
    if case == "parked" {
        state.usage.clear_rate();
    }
    let prior = case == "multi";
    if prior {
        let tool = step(session, Uuid::new_v4(), "test-model", [200, 40, 0, 0], 0.04);
        state.apply_event_at(&tool, || None, first);
    }
    if case != "missing" {
        state.apply_event_at(
            &AgentEvent::ReasoningDelta {
                session_id: session,
                message_id: id,
                delta: "private thought".into(),
            },
            || None,
            first,
        );
    }
    let delayed = case == "delayed";
    state.apply_event_at(
        &AgentEvent::TextDelta {
            session_id: session,
            message_id: if case == "mixed" { Uuid::new_v4() } else { id },
            delta: if case == "prompt parts" {
                "The parser drops the **last** token in `next()`.".into()
            } else if case == "long" {
                "LONG".repeat(500)
            } else {
                "ok".to_owned()
            },
        },
        || None,
        when(if case == "burst" {
            0
        } else if delayed {
            31_000
        } else {
            200
        }),
    );
    if case == "stale" {
        state.transcript_epoch += 1;
    }
    if case == "lagged" {
        state.usage.missed();
    }
    if case == "changed" {
        state.usage.changed();
    }
    if case == "optout" {
        state.view.output_rate = false;
    }
    let steps = if prior { 2 } else { 1 };
    let model = if case == "model" {
        "other-model"
    } else {
        "test-model"
    };
    let output = match case {
        "zero" => 0,
        "spike" => 10_000,
        _ => 20,
    };
    let mut report = step(session, id, model, [50, output, 0, 0], 0.01);
    if let AgentEvent::StepFinished { step, .. } = &mut report {
        *step = if case == "gap" { 4 } else { steps };
    }
    let end = when(if delayed {
        32_000
    } else if case == "clock" {
        150
    } else {
        1250
    });
    state.apply_event_at(&report, || None, end);
    if case == "duplicate" {
        state.apply_event_at(&report, || None, end);
    }
    let reason = match case {
        "cancelled" => TurnStopReason::Cancelled,
        "limit" => TurnStopReason::MaxSteps,
        "error" => TurnStopReason::Error,
        _ => TurnStopReason::Completed,
    };
    let done = AgentEvent::TurnFinished {
        session_id: session,
        steps,
        reason,
    };
    let outcome = TurnOutcome {
        session_id: if case == "owner" {
            Uuid::new_v4()
        } else {
            session
        },
        steps,
        reason,
        final_message_id: Some(if case == "message" {
            Uuid::new_v4()
        } else {
            id
        }),
        final_text: Some(if case == "prompt parts" {
            "The parser drops the **last** token in `next()`.".into()
        } else {
            "ok".into()
        }),
    };
    if case == "synthetic" {
        state.finish_turn_from_outcome(&outcome);
    } else {
        state.apply_event_at(&done, || None, end);
    }
    assert!(state.output_rate().is_none(), "no receipt yet");
    state.finish_mini_turn(
        if case == "job" { 8 } else { 9 },
        (case != "aborted").then_some(&outcome),
    );
    if case == "late" {
        state.apply_event_at(&report, || None, end);
    }
}

#[tokio::test]
async fn output_rate_uses_provider_counts_and_monotonic_time_for_one_completed_step_only() {
    use crate::tui::display::{Setting, TranscriptDisplay};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    assert!(!host.state.view.output_rate);
    measure(&mut host, "disabled");
    assert!(host.state.output_rate().is_none());
    submit_draft(&mut host, "/settings output rate").await;
    assert!(
        matches!(&host.state.overlay,Overlay::Settings(menu) if menu.choice()==Some(Setting::OutputRate))
    );
    assert!(fork_picker::draw(&mut host, 108, 28).contains("Output rate"));
    super::display::press(&mut host, KeyCode::Right).await;
    super::display::press(&mut host, KeyCode::F(3)).await;
    assert!(TranscriptDisplay::load(&fixture.paths.data_dir).output_rate);
    for case in ["plain", "long", "multi"] {
        measure(&mut host, case);
        assert_eq!(
            host.state.output_rate().as_deref(),
            Some("~16.0 tok/s"),
            "{case}"
        );
        submit_draft(&mut host, "/usage").await;
        let text = notice(&host);
        assert!(
            text.contains("Output rate · ~16.0 tok/s · last streamed step"),
            "{text}"
        );
        assert!(!text.contains("LONG") && !text.contains("private thought"));
    }
    submit_draft(&mut host, "/settings tps").await;
    fork_picker::draw(&mut host, 108, 28);
    super::display::press(&mut host, KeyCode::Left).await;
    super::display::press(&mut host, KeyCode::F(3)).await;
    assert!(
        !host.state.view.output_rate
            && !TranscriptDisplay::load(&fixture.paths.data_dir).output_rate
    );
    assert!(host.state.output_rate().is_none());
    host.state.view.output_rate = true;
    assert!(host.state.output_rate().is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn output_rate_rejects_incomplete_lagged_aborted_replayed_or_unreliable_streams() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in [
        "worker",
        "replay",
        "parked",
        "missing",
        "mixed",
        "burst",
        "delayed",
        "stale",
        "lagged",
        "changed",
        "optout",
        "model",
        "zero",
        "spike",
        "gap",
        "clock",
        "duplicate",
        "cancelled",
        "limit",
        "error",
        "owner",
        "message",
        "synthetic",
        "job",
        "aborted",
        "late",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.view.output_rate = true;
        measure(&mut host, case);
        assert!(host.state.output_rate().is_none(), "{case}");
        assert!(!host.state.usage_details().contains("tok/s"), "{case}");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn detailed_mini_output_rate_fits_as_one_field_and_expires_on_replay_or_agent_changes() {
    use crate::tui::{display::MiniFooter, mini::tests::measured_footer, theme::ColorMode};
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.mini_replay = Some(100);
    host.state.view.output_rate = true;
    host.state.view.colors = ColorMode::Never;
    measure(&mut host, "plain");
    for mode in [MiniFooter::Standard, MiniFooter::Compact] {
        host.state.view.mini_footer = mode;
        assert!(!measured_footer(&host.state, 160).contains("tok/s"));
    }
    host.state.view.mini_footer = MiniFooter::Detailed;
    let detailed = measured_footer(&host.state, 160);
    assert!(
        detailed.contains("~16.0 tok/s") && !detailed.contains("private thought"),
        "{detailed}"
    );
    for width in 40..=160 {
        let shown = measured_footer(&host.state, width);
        assert!(
            !shown.contains('~') || shown.contains("~16.0 tok/s"),
            "{width}: {shown}"
        );
    }
    host.state.active_agent = Some("another".into());
    assert!(!measured_footer(&host.state, 160).contains("tok/s"));
    host.state.active_agent = None;
    host.state
        .restore_usage(&stored(host.session_id, [50, 20, 0, 0], 0.02));
    assert!(!measured_footer(&host.state, 160).contains("tok/s"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[path = "usage/mini_failure.rs"]
mod mini_failure;

#[tokio::test]
async fn status_cost_keeps_the_token_suffix_or_hides_a_clipped_total() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    for (used, grouped) in [(120_000, "120.0k"), (7_500_000, "7.5M")] {
        let mut host = test_host(&fixture).await;
        for lagged in [false, true] {
            if lagged {
                host.state.usage.missed();
            } else {
                host.handle_agent_event(step(
                    host.session_id,
                    Uuid::new_v4(),
                    "test-model",
                    [used, 0, 0, 0],
                    0.2501,
                ));
            }
            let count = format!("tok {}{grouped}", if lagged { "≥" } else { "" });
            let mut saw_count = false;
            let mut saw_cutoff = false;
            let mut saw_context = false;
            for width in 45..=113 {
                let header: String = fork_picker::draw(&mut host, width, 29)
                    .chars()
                    .take(usize::from(width))
                    .collect();
                if header.contains("tok") {
                    assert!(header.contains(&count), "{header}");
                    saw_count = true;
                } else {
                    saw_cutoff = true;
                    assert!(!header.contains('$'), "{header}");
                    saw_context |= header.contains("ctx ");
                }
            }
            assert!(saw_count && saw_cutoff);
            assert_eq!(saw_context, !lagged);
        }
    }
}

#[tokio::test]
async fn status_cost_preserves_receipts_and_only_shows_qualified_subtotals_in_full() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let header = |host: &mut Host| {
        fork_picker::draw(host, 142, 29)
            .chars()
            .take(142)
            .collect::<String>()
    };
    assert!(header(&mut host).contains("$0.0000"));
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-model",
        [7, 1, 0, 0],
        0.0,
    ));
    assert!(header(&mut host).contains("unpriced"));
    assert!(!header(&mut host).contains('$'));
    let paid = step(
        session,
        Uuid::new_v4(),
        "test-model",
        [7, 1, 0, 0],
        0.000001,
    );
    host.handle_agent_event(paid.clone());
    host.handle_agent_event(paid);
    assert!(header(&mut host).contains("partial <$0.0001"));
    assert!(host
        .state
        .usage_details()
        .contains("1 step without a reported price · partial cost"));
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-model",
        [7, 1, 0, 0],
        0.25,
    ));
    assert!(header(&mut host).contains("partial $0.2500"));
    host.state.usage.missed();
    assert!(header(&mut host).contains("partial $0.2500"));
    for quiet in [false, true] {
        host.state.mini_replay = Some(1);
        host.state.mini_quiet = quiet;
        let mini = header(&mut host);
        assert!(!mini.contains('$') && !mini.contains("partial") && !mini.contains("tok "));
    }
    host.state.mini_replay = None;
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-model",
        [7, 1, 0, 0],
        f64::NAN,
    ));
    let invalid = header(&mut host);
    assert!(invalid.contains("cost unavailable"));
    assert!(!invalid.contains('$') && !invalid.contains("partial"));
}

#[tokio::test]
async fn usage_reports_only_visible_unique_unpriced_steps_and_never_rounds_tiny_charges_to_zero() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let first = step(session, Uuid::new_v4(), "test-model", [15, 2, 0, 0], 0.0);
    host.handle_agent_event(first.clone());
    host.handle_agent_event(first);
    host.handle_agent_event(step(
        Uuid::new_v4(),
        Uuid::new_v4(),
        "test-model",
        [1, 2, 0, 0],
        0.0,
    ));
    submit_draft(&mut host, "/usage").await;
    let unpriced = notice(&host);
    assert!(unpriced.contains("Last step · 15 prompt · 2 out · unpriced"));
    assert!(unpriced.contains("1 step without a reported price"));
    assert!(!unpriced.contains("partial cost") && !unpriced.contains("$0.00000"));

    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-model",
        [1, 2, 0, 0],
        0.0,
    ));
    host.handle_agent_event(step(
        session,
        Uuid::new_v4(),
        "test-model",
        [1, 3, 0, 0],
        1e-8,
    ));
    assert!(rendered_screen(&host.state).contains("<$0.0001"));
    for cmd in ["/usage", "/status"] {
        submit_draft(&mut host, cmd).await;
        let text = notice(&host);
        assert!(
            text.contains("Last step · 1 prompt · 3 out · <$0.00001"),
            "{text}"
        );
        assert!(text.contains("Session usage · 3 steps · 17 prompt · 7 out · <$0.00001"));
        assert!(text.contains("2 steps without a reported price · partial cost"));
        assert!(!text.contains("$0.00000"));
    }
    host.state.usage.missed();
    let partial = host.state.usage_details();
    assert!(partial.contains("Recorded usage · incomplete"));
    assert!(partial.contains("<$0.00001 recorded") && !partial.contains("≥<"));
    assert_eq!(host.state.tokens.steps, 3);
    assert_eq!(host.state.tokens.cost_usd, 1e-8);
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
async fn turn_tokens_show_only_the_verified_final_rate_after_step_completion() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for mini in [true, false] {
        let mut host = test_host(&fixture).await;
        if mini {
            host.state.mini_replay = Some(4);
        }
        host.state.view.output_rate = true;
        host.state.view.turn_tokens = crate::tui::display::TurnTokens::Enabled(true);
        host.state.view.hide_thinking = true;
        host.state.transcript.push(TranscriptEntry::User {
            text: "Why does the parser fail?".into(),
        });
        measure(&mut host, "normal");
        let text = fork_picker::draw(&mut host, 130, 28);
        assert!(
            text.contains("Tokens 70")
                && text.contains("last step ~16.0 tok/s")
                && !text.contains("private thought"),
            "{text}"
        );
        host.state.usage.clear_rate();
        let after = fork_picker::draw(&mut host, 130, 28);
        assert!(after.contains("Tokens 70") && !after.contains("tok/s"));
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn prompt_parts_keep_the_original_mentions_and_real_media_beside_a_complete_turn() {
    use crate::tui::theme::Theme;
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let theme = Theme::default();
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(10);
        host.state.view.output_rate = true;
        host.state.view.turn_tokens = crate::tui::display::TurnTokens::Enabled(true);
        host.state.view.hide_thinking = true;
        let ask = "Why does the parser fail? @rust, review";
        let prompt = Message::new(
            host.session_id,
            Role::User,
            vec![
                MessagePart::text(ask),
                MessagePart::image("image/png", "AAAA", Some("src/diagram.png".into())),
                MessagePart::document("application/pdf", "BBBB", Some("notes.pdf".into())),
                MessagePart::recording("audio/wav", "CCCC", Some("trace.wav".into())),
            ],
            1,
        );
        host.state.load_messages(&[prompt]);
        measure(&mut host, "prompt parts");
        let (lines, _) = render::transcript_lines(&host.state, 130, &theme);
        let full = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        for visible in [
            ask,
            "The parser drops the last token in next().",
            "Tokens 70",
            "last step ~16.0 tok/s",
        ] {
            assert!(full.contains(visible), "{visible}\n{full}");
        }
        for hidden in [
            "src/",
            "AAAA",
            "BBBB",
            "CCCC",
            "private thought",
            "**last**",
        ] {
            assert!(!full.contains(hidden), "{full}");
        }
        for label in [
            "@rust",
            "[image: diagram.png]",
            "[PDF: notes.pdf]",
            "[audio: trace.wav]",
        ] {
            assert!(
                lines
                    .iter()
                    .flat_map(|line| &line.spans)
                    .any(|span| span.content == label
                        && span.style.bg == Some(theme.surface_alt)
                        && span
                            .style
                            .add_modifier
                            .contains(ratatui::style::Modifier::BOLD)),
                "missing {label}\n{full}"
            );
        }
        assert!(lines
            .iter()
            .flat_map(|line| &line.spans)
            .any(|span| span.content == "last"
                && span
                    .style
                    .add_modifier
                    .contains(ratatui::style::Modifier::BOLD)));
        host.state.view.hide_thinking = false;
        let revealed = fork_picker::draw(&mut host, 130, 42);
        assert!(
            revealed.contains("private thought") && revealed.contains("Tokens 70"),
            "{revealed}"
        );
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn sidebar_targets_follow_visible_receipts_and_reset_on_new_chat_without_sending() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.sidebar = true;
    host.state.targets.cost = Some("0.12".parse().unwrap());
    host.state.targets.tokens = Some(500);
    let old = host.session_id;
    let draw = |host: &mut Host| fork_picker::draw(host, 142, 33);
    let empty = draw(&mut host);
    assert_eq!(empty.matches("No receipts").count(), 2, "{empty}");
    let event = step(old, Uuid::new_v4(), "test-model", [100, 50, 20, 30], 0.08);
    host.handle_agent_event(event.clone());
    host.handle_agent_event(event);
    let first = draw(&mut host);
    assert!(
        first.contains("Cost target      $0.04 left")
            && first.contains("Token target     300 left"),
        "{first}"
    );
    host.handle_agent_event(step(
        old,
        Uuid::new_v4(),
        "test-model",
        [100, 100, 0, 100],
        0.04,
    ));
    let exact = draw(&mut host);
    assert_eq!(exact.matches("Reached").count(), 2, "{exact}");
    host.new_session();
    let new = host.session_id;
    assert_ne!(new, old);
    host.handle_agent_event(step(
        old,
        Uuid::new_v4(),
        "test-model",
        [500, 0, 0, 0],
        0.12,
    ));
    let reset = draw(&mut host);
    assert_eq!(reset.matches("No receipts").count(), 2, "{reset}");
    host.state
        .restore_usage(&Message::text(new, Role::Assistant, "no price", 0));
    host.handle_agent_event(step(new, Uuid::new_v4(), "test-model", [10, 0, 0, 0], 0.02));
    let partial = draw(&mut host);
    assert_eq!(partial.matches("Incomplete").count(), 2, "{partial}");
    assert!(!partial.contains("no price") && !partial.contains("$0.1 left"));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
