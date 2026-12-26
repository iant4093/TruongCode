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
