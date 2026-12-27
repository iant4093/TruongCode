use super::*;
use opencode_core::{MessagePart, Role};

fn text(host: &Host, id: Uuid) -> String {
    host.state
        .transcript
        .iter()
        .filter_map(|entry| match entry {
            TranscriptEntry::Assistant { message_id, text } if *message_id == id => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect()
}

fn activate(host: &mut Host, job: u64) {
    host.job_seq = job;
    host.active_job = Some(job);
    host.turn_runner = Some(host.runner.clone());
    host.state.live_tab_job = Some(job);
    host.state.busy = true;
    host.state.turn_finished_seen = false;
}

fn delta(host: &mut Host, id: Uuid, s: &str) {
    host.handle_agent_event(AgentEvent::TextDelta {
        session_id: host.session_id,
        message_id: id,
        delta: s.into(),
    });
}

#[tokio::test]
async fn replayed_step_preserves_the_next_retry_and_argument_progress_only_while_live() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let mut saved = Message::text(session_id, Role::Assistant, "old reply", 2);
    saved
        .parts
        .push(MessagePart::step_meta("test", 5, 3, 0, 0, 0.125));
    host.state.load_messages(std::slice::from_ref(&saved));
    activate(&mut host, 1);
    let totals = host.state.tokens;
    assert_eq!(totals.steps, 1);
    let live = Uuid::new_v4();
    let finish = |message_id| AgentEvent::StepFinished {
        session_id,
        message_id,
        model_id: "test".into(),
        step: 1,
        usage: Default::default(),
        cost_usd: 0.25,
    };
    let retry = || AgentEvent::ProviderRetry {
        session_id,
        message_id: live,
        attempt: 1,
        delay_ms: 50,
        status: Some(429),
    };
    let progress = || AgentEvent::ToolInputProgress {
        session_id,
        message_id: live,
        pending_calls: 1,
        argument_bytes: 1234,
    };
    host.handle_agent_event(retry());
    host.handle_agent_event(finish(saved.id));
    assert_eq!(
        host.state.retrying.as_deref(),
        Some("Retry 1 after 50 ms · HTTP 429")
    );
    assert!(rendered_screen(&host.state).contains("HTTP 429"));
    host.handle_agent_event(progress());
    host.handle_agent_event(finish(saved.id));
    assert_eq!(
        host.state.tool_input,
        Some((live, "Preparing tool call · 1 KiB".into()))
    );
    assert!(rendered_screen(&host.state).contains("Preparing tool call"));
    assert_eq!(host.state.tokens, totals);

    // A new, mismatched step is not a replay. Stop showing prior progress.
    host.handle_agent_event(finish(Uuid::new_v4()));
    assert!(host.state.tool_input.is_none());
    assert_eq!(host.state.tokens.steps, 2);
    host.handle_agent_event(retry());
    assert!(host.state.retrying.is_some());
    host.state.cancelling = true;
    host.handle_agent_event(finish(saved.id));
    assert!(host.state.retrying.is_none());
    host.state.cancelling = false;

    // Reloading the current report during a stream still retires that
    // exact provisional call on its own duplicate finish notification.
    host.handle_agent_event(progress());
    assert!(host.state.tool_input.is_some());
    host.state
        .usage_step(live, "test", Default::default(), 0.125);
    host.handle_agent_event(finish(live));
    assert!(host.state.tool_input.is_none());
    assert_eq!(host.state.tokens.steps, 3);
    assert_eq!(host.state.tokens.cost_usd, 0.5);
    assert_eq!(host.state.transcript.len(), 1);
}

#[tokio::test]
async fn retry_receipt_never_replaces_live_argument_progress_with_a_delayed_step() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let restored = Message::text(session_id, Role::Assistant, "saved reply", 2);
    host.state.load_messages(std::slice::from_ref(&restored));
    activate(&mut host, 1);
    let completed = Uuid::new_v4();
    host.handle_agent_event(AgentEvent::StepFinished {
        session_id,
        message_id: completed,
        model_id: "test".into(),
        step: 1,
        usage: Default::default(),
        cost_usd: 0.0,
    });
    let retry = |message_id| AgentEvent::ProviderRetry {
        session_id,
        message_id,
        attempt: 1,
        delay_ms: 500,
        status: Some(429),
    };
    let live = Uuid::new_v4();
    host.handle_agent_event(AgentEvent::ToolInputProgress {
        session_id,
        message_id: live,
        pending_calls: 1,
        argument_bytes: 1234,
    });
    let progress = host.state.tool_input.clone();
    let rows = host.state.transcript.len();
    assert_eq!(progress, Some((live, "Preparing tool call · 1 KiB".into())));
    for stale in [completed, restored.id, Uuid::nil(), Uuid::new_v4()] {
        host.handle_agent_event(retry(stale));
        assert_eq!(host.state.tool_input, progress);
        assert!(host.state.retrying.is_none());
    }
    host.handle_agent_event(AgentEvent::ProviderRetry {
        session_id: Uuid::new_v4(),
        message_id: live,
        attempt: 1,
        delay_ms: 500,
        status: Some(429),
    });
    assert_eq!(host.state.tool_input, progress);
    assert!(host.state.retrying.is_none());
    let shown = rendered_screen(&host.state);
    assert!(
        shown.contains("Preparing tool call · 1 KiB") && !shown.contains("HTTP 429"),
        "{shown}"
    );
    // Only this session's exact provisional message can change phase.
    host.handle_agent_event(retry(live));
    assert!(host.state.tool_input.is_none());
    let expected = Some("Retry 1 after 500 ms · HTTP 429");
    assert_eq!(host.state.retrying.as_deref(), expected);
    let progress_for = |message_id| AgentEvent::ToolInputProgress {
        session_id,
        message_id,
        pending_calls: 1,
        argument_bytes: 1234,
    };
    host.handle_agent_event(progress_for(Uuid::new_v4()));
    assert_eq!(host.state.retrying.as_deref(), expected);
    assert!(host.state.tool_input.is_none());
    host.handle_agent_event(progress_for(live));
    assert!(host.state.retrying.is_none());
    assert_eq!(host.state.tool_input, progress);
    host.handle_agent_event(AgentEvent::ToolInputProgress {
        session_id,
        message_id: live,
        pending_calls: 0,
        argument_bytes: 0,
    });
    for stale in [completed, restored.id, Uuid::nil()] {
        host.handle_agent_event(retry(stale));
        assert!(host.state.retrying.is_none());
    }
    assert_eq!(host.state.tokens.steps, 1);
    assert_eq!(host.state.transcript.len(), rows);
}

fn finished(session_id: Uuid, id: Uuid, body: &str) -> TurnOutcome {
    TurnOutcome {
        session_id,
        steps: 1,
        reason: TurnStopReason::Completed,
        final_message_id: Some(id),
        final_text: Some(body.into()),
    }
}

#[tokio::test]
async fn lagged_completed_turn_recovers_a_missing_or_fragmented_answer_without_replacing_the_draft()
{
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    host.state.composer.set_text("follow up later");
    for job in 1..=2 {
        activate(&mut host, job);
        let row = Message::text(
            session_id,
            Role::Assistant,
            "α before, middle and end",
            opencode_core::now_millis(),
        );
        host.runtime.repository.append_message(&row).unwrap();
        if job == 1 {
            delta(&mut host, row.id, "α before");
        }
        host.missed_events(4);
        if job == 1 {
            delta(&mut host, row.id, "end");
        }
        host.handle_background(Background::Turn {
            job_id: job,
            result: Ok(finished(session_id, row.id, "α before, middle and end")),
        })
        .await;
        assert_eq!(text(&host, row.id), "α before, middle and end");
        assert_eq!(host.state.composer.text(), "follow up later");
        assert!(!host.state.busy);
        delta(&mut host, row.id, "late duplicate");
        assert_eq!(text(&host, row.id), "α before, middle and end");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn lag_recovery_rejects_another_owner_cancelled_tool_or_outdated_answer() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    for (i, reason) in ["other", "cancel", "tool", "changed", "replaced"]
        .into_iter()
        .enumerate()
    {
        let job = i as u64 + 1;
        activate(&mut host, job);
        let mut row = Message::text(
            session_id,
            Role::Assistant,
            "private reply",
            opencode_core::now_millis(),
        );
        if reason == "tool" {
            row.parts
                .push(MessagePart::tool_call("id", "read", serde_json::json!({})));
        }
        host.runtime.repository.append_message(&row).unwrap();
        let mut outcome = finished(session_id, row.id, "private reply");
        host.missed_events(2);
        match reason {
            "other" => outcome.session_id = Uuid::new_v4(),
            "cancel" => outcome.reason = TurnStopReason::Cancelled,
            "changed" => outcome.final_text = Some("unrelated text".into()),
            "replaced" => host.state.transcript_epoch += 1,
            _ => {}
        }
        host.handle_background(Background::Turn {
            job_id: job,
            result: Ok(outcome),
        })
        .await;
        assert_eq!(text(&host, row.id), "", "{reason}");
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queued_events_cannot_duplicate_restored_text_tools_or_steers() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let user = Message::text(session_id, Role::User, "message sent once", 1);
    let mut row = Message::text(session_id, Role::Assistant, "saved body", 2);
    row.parts
        .push(MessagePart::reasoning("thinking once", None));
    row.parts.push(MessagePart::tool_call(
        "call",
        "read",
        serde_json::json!({"path":"ok"}),
    ));
    let repo = &host.runtime.repository;
    repo.append_message(&user).unwrap();
    repo.append_message(&row).unwrap();
    let message_id = row.id;
    for event in [
        AgentEvent::SteerInjected {
            session_id,
            message_id: user.id,
            text: "message sent once".into(),
        },
        AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: "saved body".into(),
        },
        AgentEvent::ReasoningDelta {
            session_id,
            message_id,
            delta: "thinking once".into(),
        },
        AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: "call".into(),
            name: "read".into(),
            arguments: serde_json::json!({"path":"ok"}),
        },
    ] {
        host.runner.config().events.publish(event);
    }
    host.load_session(session_id).await;
    host.drain_events();
    assert_eq!(text(&host, message_id), "saved body");
    assert_eq!(host.state.tool_count(), 1);
    assert_eq!(
        host.state
            .transcript
            .iter()
            .filter(|e| matches!(e, TranscriptEntry::Reasoning { .. }))
            .count(),
        1
    );
    assert_eq!(
        host.state
            .transcript
            .iter()
            .filter(|e| matches!(e, TranscriptEntry::User { .. }))
            .count(),
        1
    );
    let fresh = Uuid::new_v4();
    activate(&mut host, 2);
    delta(&mut host, fresh, "new");
    delta(&mut host, message_id, "old");
    delta(&mut host, fresh, " text");
    assert_eq!(host.state.stream_assistant, Some(fresh));
    assert_eq!(text(&host, fresh), "new text");
    assert_eq!(text(&host, message_id), "saved body");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn replayed_compaction_cannot_duplicate_a_cutoff_or_stop_a_new_stream() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let cutoff = Uuid::new_v4();
    let mut row = Message::text(session_id, Role::User, "", 2);
    row.parts = vec![MessagePart::compaction("summary", cutoff)];
    host.runtime.repository.append_message(&row).unwrap();
    host.load_session(session_id).await;
    activate(&mut host, 1);
    let active = Uuid::new_v4();
    delta(&mut host, active, "begin");
    let compact = |id| AgentEvent::ContextCompacted {
        session_id,
        summary: "summary".into(),
        compacted_up_to_message_id: id,
    };
    host.handle_agent_event(compact(cutoff));
    assert_eq!(host.state.stream_assistant, Some(active));
    let next = Uuid::new_v4();
    host.handle_agent_event(compact(next));
    assert_eq!(host.state.stream_assistant, None);
    host.handle_agent_event(compact(next));
    assert_eq!(
        host.state
            .transcript
            .iter()
            .filter(|e| matches!(e, TranscriptEntry::Compaction { .. }))
            .count(),
        2
    );
    endpoint.shutdown();
}

#[test]
fn stopped_shell_receipt_cannot_be_opened_by_a_diff_or_an_unreviewed_local_toggle() {
    let session = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let mut state = AppState::new(".");
    state.session_id = Some(session);
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id: session,
        message_id: owner,
        call_id: "one".into(),
        name: "bash".into(),
        arguments: serde_json::json!({"command":"DO_NOT_REPLAY"}),
    });
    state.apply_event(&AgentEvent::ToolCallCompleted {
        session_id: session,
        message_id: owner,
        call_id: "one".into(),
        name: "bash".into(),
        output: "PRIVATE_STOPPED".into(),
        is_error: true,
        cancelled: true,
        exit_code: Some(0),
        truncated: false,
        diff: Some("+PRIVATE_DIFF".into()),
        images: vec![],
    });
    let card = state.tool_card(0).unwrap();
    assert_eq!(card.status, ToolStatus::Cancelled);
    assert!(!card.expanded && card.is_error && card.exit_code.is_none());
    assert!(!state.toggle_latest_tool());
    let screen = rendered_screen(&state);
    assert!(screen.contains("bash · cancelled"), "{screen}");
    assert!(!screen.contains("PRIVATE_"));
}

#[test]
fn typed_tool_cancellation_never_follows_output_text_or_the_turn_stop_reason() {
    let session = Uuid::new_v4();
    let mut state = AppState::new(".");
    state.session_id = Some(session);
    let call =
        |id| MessagePart::tool_call(id, "bash", serde_json::json!({"command":"PRIVATE_COMMAND"}));
    state.load_messages(&[
        Message::new(
            session,
            Role::Assistant,
            vec![call("a"), call("b"), call("c")],
            200,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![
                MessagePart::cancelled_tool_result("a", "bash", "PRIVATE_CANCELLED_OUTPUT"),
                MessagePart::tool_result("b", "bash", "Cancelled by user", true, false),
            ],
            3300,
        ),
    ]);
    state.last_stop = Some(TurnStopReason::Cancelled);
    let screen = rendered_screen(&state);
    assert_eq!(
        screen.matches("bash · cancelled 3.1s").count(),
        1,
        "{screen}"
    );
    assert!(
        screen.contains("bash · failed 3.1s") && screen.contains("bash · Outcome unknown"),
        "{screen}"
    );
    assert!(!screen.contains("PRIVATE_COMMAND") && !screen.contains("PRIVATE_CANCELLED_OUTPUT"));
    assert_eq!(state.tool_card(1).unwrap().status, ToolStatus::Error);
    assert_eq!(state.tool_card(2).unwrap().status, ToolStatus::Unknown);
    let stopped = state.tool_card(0).unwrap();
    assert_eq!(stopped.status, ToolStatus::Cancelled);
    assert!(stopped.is_error && !stopped.expanded);
    assert_eq!(stopped.output, "PRIVATE_CANCELLED_OUTPUT");
    for width in [22, 24, 27, 40] {
        let (lines, ranges) = crate::tui::render::transcript_lines(
            &state,
            width,
            &crate::tui::theme::Theme::default(),
        );
        let heading = &lines[ranges[0].0];
        assert!(
            heading.width() <= width && heading.to_string().contains("bash · cancelled"),
            "{heading:?}"
        );
    }
    state.mini_replay = Some(5);
    state.mini_quiet = true;
    let compact = rendered_screen(&state);
    assert!(
        compact.contains("bash · cancelled") && compact.contains("bash · failed"),
        "{compact}"
    );
    assert!(!compact.contains("Outcome unknown"));
}

#[test]
fn typed_tool_cancellation_keeps_imported_task_receipts_out_of_the_success_path() {
    let mut state = AppState::new(".");
    let session = Uuid::new_v4();
    state.session_id = Some(session);
    let mut stopped = MessagePart::cancelled_tool_result("b", "todowrite", "PRIVATE_OUTPUT");
    // Imported data can contain contradictory flags. A cancellation can
    // never grant permission to promote the attempted edit to task state.
    if let MessagePart::ToolResult { is_error, .. } = &mut stopped {
        *is_error = false;
    }
    let call = |id, status: &str| {
        MessagePart::tool_call(
            id,
            "todowrite",
            serde_json::json!({
                "todos":[{"status":status, "content":"PRIVATE_TASK"}]
            }),
        )
    };
    state.load_messages(&[
        Message::new(
            session,
            Role::Assistant,
            vec![call("a", "pending"), call("b", "completed")],
            1,
        ),
        Message::new(
            session,
            Role::Tool,
            vec![
                MessagePart::tool_result("a", "todowrite", "Task list updated.", false, false),
                stopped,
            ],
            2,
        ),
    ]);
    assert_eq!(state.todos.len(), 1);
    assert_eq!(state.todos[0].status, opencode_core::TodoStatus::Pending);
    let card = state.tool_card(1).unwrap();
    assert!(card.is_error);
    assert_eq!(card.status, ToolStatus::Cancelled);
    assert_eq!(card.output, "Task update cancelled.");
    assert!(!rendered_screen(&state).contains("PRIVATE_"));
}

#[test]
fn typed_tool_cancellation_stops_the_owned_clock_without_marking_workers_active() {
    let session = Uuid::new_v4();
    let mut state = AppState::new(".");
    state.session_id = Some(session);
    state.busy = true;
    let owner = Uuid::new_v4();
    state.apply_event(&AgentEvent::ToolCallStarted {
        session_id: session,
        message_id: owner,
        call_id: "launch".into(),
        name: "subagent".into(),
        arguments: serde_json::json!({"prompt":"PRIVATE_PROMPT", "background":true}),
    });
    state.apply_event(&AgentEvent::ToolCallProgress {
        session_id: session,
        call_id: "launch".into(),
        delta: "PRIVATE_PROGRESS".into(),
    });
    let done = |session_id, cancelled| AgentEvent::ToolCallCompleted {
        session_id,
        message_id: owner,
        call_id: "launch".into(),
        name: "subagent".into(),
        output: "Worker active".into(),
        is_error: cancelled,
        cancelled,
        exit_code: None,
        truncated: false,
        diff: None,
        images: vec![],
    };
    state.apply_event(&done(Uuid::new_v4(), true));
    assert_eq!(state.tool_card(0).unwrap().status, ToolStatus::Running);
    state.apply_event(&done(session, true));
    let card = state.tool_card(0).unwrap().clone();
    assert_eq!(card.status, ToolStatus::Cancelled);
    assert!(card.is_error && card.duration_ms.is_some());
    assert!(card.started_at.is_none() && card.progress.is_empty());
    state.bind_worker_activity(&[(owner, "launch".into())]);
    assert!(!state.worker_active());
    let screen = rendered_screen(&state);
    assert!(screen.contains("subagent · cancelled"), "{screen}");
    for hidden in ["Worker active", " · failed", "PRIVATE_"] {
        assert!(!screen.contains(hidden), "{screen}");
    }
    state.apply_event(&done(session, false));
    assert_eq!(state.tool_card(0), Some(&card));
}

#[tokio::test]
async fn typed_tool_cancellation_persists_a_stopped_subtask_even_after_switching_jobs() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let parent_id = host.session_id;
    for (job, current) in [(1, true), (2, false)] {
        let child_id = host
            .runtime
            .repository
            .create_session(
                &NewSession::new(&host.runtime.workspace_key, "test-model")
                    .with_parent_id(parent_id)
                    .with_mode(AgentMode::Explore),
            )
            .unwrap()
            .id;
        let call_id = format!("subtask-{child_id}");
        if current {
            host.state.begin_subtask(&call_id, serde_json::Value::Null);
        }
        activate(&mut host, if current { job } else { job + 1 });
        let before = host.state.transcript.clone();
        host.handle_background(Background::Subtask(Box::new(SubtaskOutcome {
            job_id: job,
            parent_id,
            child_id,
            call_id: call_id.clone(),
            agent: "explore".into(),
            model_id: "test-model".into(),
            prompt: "PRIVATE_CHILD".into(),
            result: Ok(TurnOutcome {
                session_id: child_id,
                steps: 1,
                reason: TurnStopReason::Cancelled,
                final_message_id: None,
                final_text: None,
            }),
        })))
        .await;
        let saved = host.runtime.repository.load_messages(parent_id).unwrap();
        assert_eq!(saved.len(), job as usize * 2);
        assert_eq!(saved[saved.len() - 2].id, child_id);
        assert!(matches!(saved.last().unwrap().parts.as_slice(),
            [MessagePart::ToolResult { call_id: id, output, is_error: true, cancelled: true, .. }]
            if *id == call_id && output == "The subtask was cancelled."));
        if current {
            assert_eq!(host.state.last_stop, Some(TurnStopReason::Cancelled));
            let card = host.state.tool_card(0).unwrap();
            assert_eq!(card.status, ToolStatus::Cancelled);
            assert!(card.is_error && card.duration_ms.is_some() && !card.expanded);
        } else {
            assert_eq!(host.state.transcript, before);
            assert_eq!(host.active_job, Some(job + 1));
        }
        let mut replay = AppState::new(".");
        replay.session_id = Some(parent_id);
        replay.load_messages(&saved);
        assert_eq!(
            replay.tool_card(job as usize - 1).unwrap().status,
            ToolStatus::Cancelled
        );
        assert!(!rendered_screen(&replay).contains("PRIVATE_CHILD"));
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn hidden_live_calls_keep_their_clock_until_the_owning_turn_ends() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let saved = host
        .runtime
        .repository
        .get_session(session_id)
        .unwrap()
        .unwrap();
    let start = |message_id| AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: "shared".into(),
        name: "bash".into(),
        arguments: serde_json::json!({"command":"PRIVATE_COMMAND"}),
    };
    activate(&mut host, 1);
    host.handle_agent_event(start(Uuid::new_v4()));
    host.handle_agent_event(AgentEvent::ToolCallProgress {
        session_id,
        call_id: "shared".into(),
        delta: "Running in foreground".into(),
    });
    let live = host.state.tool_card(0).unwrap().clone();
    assert_eq!(live.status, ToolStatus::Running);
    assert!(live.started_at.is_some());
    assert!(rendered_screen(&host.state).contains(" · running"));
    host.change_live_tab(None).unwrap();
    assert_ne!(host.session_id, session_id);
    assert_eq!(host.live_tabs[&session_id].state.tool_card(0), Some(&live));
    assert!(host.state.tool_card(0).is_none());
    host.change_live_tab(Some(&saved)).unwrap();
    assert_eq!(host.state.tool_card(0), Some(&live));
    host.handle_agent_event(AgentEvent::TurnFinished {
        session_id,
        steps: 1,
        reason: TurnStopReason::Cancelled,
    });
    let row = host.state.tool_card(0).unwrap();
    assert_eq!(row.status, ToolStatus::Unknown);
    assert!(row.started_at.is_none() && row.progress.is_empty());
    assert!(host.state.foreground_shells().next().is_none());
    assert!(!host.state.can_inspect_output());
    let screen = rendered_screen(&host.state);
    assert!(screen.contains("Outcome unknown"), "{screen}");
    assert!(screen.contains("? bash · Outcome unknown"), "{screen}");
    assert!(!screen.contains(" · running") && !screen.contains("PRIVATE_COMMAND"));
    host.state.mini_replay = Some(10);
    host.state.mini_quiet = true;
    assert!(!rendered_screen(&host.state).contains("Outcome unknown"));
    host.state.selected_tool = Some(0);
    assert!(rendered_screen(&host.state).contains("Outcome unknown"));
    host.state.mini_quiet = false;
    assert!(host.state.toggle_tool_card(0));
    let expanded = rendered_screen(&host.state);
    assert!(expanded.contains("Check the current state before retrying."));
    assert!(!expanded.contains("Running in foreground") && !expanded.contains("PRIVATE_COMMAND"));
    host.state.view.hide_tool_details = true;
    let hidden = rendered_screen(&host.state);
    assert!(hidden.contains("Outcome unknown") && !hidden.contains("Check the current state"));
    host.state.view.hide_tool_details = false;
    activate(&mut host, 2);
    host.handle_agent_event(start(Uuid::new_v4()));
    assert_eq!(host.state.tool_card(0).unwrap().status, ToolStatus::Unknown);
    assert_eq!(host.state.tool_card(1).unwrap().status, ToolStatus::Running);
    host.state.finish_turn_with_error("test error");
    assert_eq!(host.state.tool_card(1).unwrap().status, ToolStatus::Unknown);
    assert!(host
        .runtime
        .repository
        .load_messages(session_id)
        .unwrap()
        .is_empty());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn hidden_tab_uses_newest_persisted_title_even_when_events_arrive_late() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let hidden = host.session_id;
    host.rename_session(hidden, "Earlier name".into());
    activate(&mut host, 1);
    host.change_live_tab(None).unwrap();
    let visible = host.session_id;
    let current_title = host.state.session_title.clone();
    let updated = host
        .runtime
        .repository
        .update_session_title(hidden, "Revised name")
        .unwrap();
    host.live_checked = None;
    assert!(host.poll_live_tabs().await);
    assert_eq!(host.state.tabs.find(hidden).unwrap().title, "Revised name");
    assert_eq!(host.session_id, visible);
    assert_eq!(host.state.session_title, current_title);
    host.handle_agent_event(AgentEvent::SessionUpdated {
        session_id: hidden,
        title: Some("Earlier name".into()),
        updated_at: updated.updated_at,
    });
    assert_eq!(host.state.tabs.find(hidden).unwrap().title, "Revised name");
    host.change_live_tab(Some(&updated)).unwrap();
    assert_eq!(host.state.session_title, "Revised name");
    assert!(host.state.busy);
    endpoint.shutdown();
}

#[tokio::test]
async fn lost_explicit_compaction_event_is_recovered_once_from_its_durable_row() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    let cutoff = Uuid::new_v4();
    let mut row = Message::text(session_id, Role::User, "", 1);
    row.parts = vec![MessagePart::compaction("saved summary", cutoff)];
    host.runtime.repository.append_message(&row).unwrap();
    let count = |host: &Host| {
        host.state
            .transcript
            .iter()
            .filter(|e| matches!(e, TranscriptEntry::Compaction { .. }))
            .count()
    };
    for job in 1..=3 {
        activate(&mut host, job);
        host.missed_events(1);
        let result = CompactionResult {
            message_id: if job == 1 { Uuid::new_v4() } else { row.id },
            compacted_up_to_message_id: cutoff,
            summary: if job == 2 {
                "wrong text".into()
            } else {
                "saved summary".into()
            },
        };
        host.handle_background(Background::Compact {
            job_id: job,
            result: Ok(Some(result)),
        })
        .await;
        assert_eq!(count(&host), usize::from(job == 3));
    }
    assert!(rendered_screen(&host.state).contains("saved summary"));
    host.handle_agent_event(AgentEvent::ContextCompacted {
        session_id,
        summary: "late duplicate".into(),
        compacted_up_to_message_id: cutoff,
    });
    assert_eq!(count(&host), 1);
    assert!(!rendered_screen(&host.state).contains("late duplicate"));
    endpoint.shutdown();
}
