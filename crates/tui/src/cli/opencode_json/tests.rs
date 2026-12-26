use super::*;

fn records(out: &[u8]) -> Vec<Value> {
    std::str::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn retry_and_chunked_unicode_keep_one_parent_step_and_real_usage() {
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let mut stream = Stream::new(session_id, false);
    let mut out = Vec::new();
    let delta = format!("{}文\n", "x".repeat(TEXT_LIMIT - 1));
    for event in [
        AgentEvent::ProviderRetry {
            session_id,
            message_id,
            attempt: 1,
            delay_ms: 250,
            status: Some(429),
        },
        AgentEvent::ProviderRetry {
            session_id,
            message_id,
            attempt: 2,
            delay_ms: u64::MAX,
            status: None,
        },
        AgentEvent::ReasoningDelta {
            session_id,
            message_id,
            delta: "not requested".into(),
        },
        AgentEvent::TextDelta {
            session_id: Uuid::new_v4(),
            message_id,
            delta: "worker".into(),
        },
        AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: delta.clone(),
        },
        AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: "done".into(),
        },
        AgentEvent::StepFinished {
            session_id,
            message_id,
            step: 1,
            model_id: "m".into(),
            usage: TokenUsage {
                input_tokens: 2,
                output_tokens: 10,
                cache_read_tokens: 3,
                cache_write_tokens: 4,
            },
            cost_usd: 0.025,
        },
    ] {
        stream.handle(&mut out, &event).unwrap();
    }
    stream
        .finish(&mut out, TurnStopReason::Completed, false)
        .unwrap();
    let events = records(&out);
    assert_eq!(events.len(), 6);
    assert_eq!(events[0]["type"], "step_start");
    assert_eq!(events[1]["messageID"], json!(message_id));
    assert_eq!(
        events[1]["nextRetryAt"].as_i64().unwrap() - events[1]["timestamp"].as_i64().unwrap(),
        250
    );
    assert_eq!(events[2]["nextRetryAt"], i64::MAX);
    let combined: String = events[3..5]
        .iter()
        .map(|r| r["part"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(combined, format!("{delta}done"));
    assert_ne!(events[3]["part"]["id"], events[4]["part"]["id"]);
    assert_eq!(events[5]["part"]["cost"], 0.025);
    assert_eq!(
        events[5]["part"]["tokens"],
        json!({"input":2,"output":10,"reasoning":0,"cache":{"read":3,"write":4}})
    );
}

#[test]
fn incomplete_calls_lag_and_cancellation_never_report_success() {
    for case in 0..5 {
        let session_id = Uuid::new_v4();
        let message_id = Uuid::new_v4();
        let mut out = Vec::new();
        let mut stream = Stream::new(session_id, false);
        let start = AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: "a".into(),
            name: "read".into(),
            arguments: json!({"path":"uncommitted"}),
        };
        let result = match case {
            0 => stream.incomplete(&mut out),
            1 => stream.handle(
                &mut out,
                &AgentEvent::ToolCallCompleted {
                    session_id,
                    message_id,
                    call_id: "orphan".into(),
                    name: "read".into(),
                    output: "unexpected".into(),
                    is_error: false,
                    cancelled: false,
                    exit_code: None,
                    truncated: false,
                    diff: None,
                    images: vec![],
                },
            ),
            2 => {
                stream.handle(&mut out, &start).unwrap();
                stream.finish(&mut out, TurnStopReason::Completed, false)
            }
            3 => {
                stream.input_bytes = INPUT_LIMIT;
                stream.handle(&mut out, &start)
            }
            _ => {
                stream.handle(&mut out, &start).unwrap();
                stream.finish(&mut out, TurnStopReason::Cancelled, false)
            }
        };
        assert_eq!(result.is_err(), case != 4);
        let events = records(&out);
        assert_eq!(events.last().unwrap()["type"], "error");
        assert!(!events
            .iter()
            .any(|e| e["type"] == "step_finish" || e["type"] == "tool_use"));
        let raw = String::from_utf8(out).unwrap();
        assert!(!raw.contains("uncommitted") && !raw.contains("unexpected"));
    }
}

#[test]
fn out_of_order_receipts_keep_original_inputs_and_skip_private_payloads() {
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let mut stream = Stream::new(session_id, false);
    let mut out = Vec::new();
    stream
        .handle(
            &mut out,
            &AgentEvent::StepFinished {
                session_id,
                message_id,
                step: 1,
                model_id: "m".into(),
                usage: TokenUsage::default(),
                cost_usd: 0.0,
            },
        )
        .unwrap();
    for id in ["first", "second"] {
        stream
            .handle(
                &mut out,
                &AgentEvent::ToolCallStarted {
                    session_id,
                    message_id,
                    call_id: id.into(),
                    name: "read".into(),
                    arguments: json!({"path":id}),
                },
            )
            .unwrap();
    }
    for id in ["second", "first"] {
        stream
            .handle(
                &mut out,
                &AgentEvent::ToolCallCompleted {
                    session_id,
                    message_id,
                    call_id: id.into(),
                    name: "read".into(),
                    output: id.into(),
                    is_error: id == "second",
                    cancelled: false,
                    exit_code: None,
                    truncated: true,
                    diff: Some("private-diff".into()),
                    images: vec![opencode_core::ToolResultImage {
                        media_type: "image/png".into(),
                        data: "private-image".into(),
                        name: None,
                    }],
                },
            )
            .unwrap();
    }
    stream
        .finish(&mut out, TurnStopReason::MaxSteps, false)
        .unwrap();
    let events = records(&out);
    assert_eq!(events.len(), 4);
    for row in &events[1..=2] {
        assert_eq!(row["part"]["state"]["input"]["path"], row["part"]["id"]);
        assert_eq!(row["part"]["state"]["metadata"]["truncated"], true);
    }
    assert_eq!(events[1]["part"]["state"]["error"], "second");
    assert_eq!(events[2]["part"]["state"]["output"], "first");
    assert_eq!(events[3]["part"]["reason"], "tool-calls");
    assert!(!String::from_utf8(out).unwrap().contains("private-"));
}

#[test]
fn waits_close_each_real_parent_step_once_even_if_another_consumer_claims_the_result() {
    let session_id = Uuid::new_v4();
    let worker = Uuid::new_v4();
    let mut out = Vec::new();
    let mut stream = Stream::new(session_id, false);
    let wait = |id| AgentEvent::BackgroundWait {
        session_id: id,
        shell_ids: vec![],
        worker_ids: vec![worker],
    };
    stream.handle(&mut out, &wait(worker)).unwrap();
    assert!(out.is_empty());
    let message_id = Uuid::new_v4();
    stream
        .handle(
            &mut out,
            &AgentEvent::StepFinished {
                session_id,
                message_id,
                step: 1,
                model_id: "m".into(),
                usage: TokenUsage {
                    input_tokens: 2,
                    output_tokens: 4,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                },
                cost_usd: 0.01,
            },
        )
        .unwrap();
    stream.handle(&mut out, &wait(session_id)).unwrap();
    stream
        .handle(
            &mut out,
            &AgentEvent::BackgroundWait {
                session_id,
                shell_ids: vec!["sh_01bac786".into()],
                worker_ids: vec![],
            },
        )
        .unwrap();
    stream
        .finish(&mut out, TurnStopReason::Completed, false)
        .unwrap();
    let events = records(&out);
    assert_eq!(
        events
            .iter()
            .map(|e| e["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "step_start",
            "step_finish",
            "background_wait",
            "background_wait"
        ]
    );
    assert_eq!(events[1]["part"]["tokens"]["output"], 4);
    assert_eq!(events[2]["jobs"], json!([{"kind":"subagent","id":worker}]));
    assert_eq!(
        events[3]["jobs"],
        json!([{"kind":"shell","id":"sh_01bac786"}])
    );
    for event in &events {
        assert_eq!(event["sessionID"], json!(session_id));
    }
    let mut bad = Stream::new(session_id, false);
    let mut out = Vec::new();
    assert!(bad.handle(&mut out, &wait(session_id)).is_err());
    assert_eq!(records(&out)[0]["type"], "error");
}

#[test]
fn pending_calls_respect_separate_runner_limits_and_never_publish_incomplete_inputs() {
    let session_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();
    let start = |id: String, name: String| AgentEvent::ToolCallStarted {
        session_id,
        message_id,
        call_id: id,
        name,
        arguments: json!({}),
    };
    let mut stream = Stream::new(session_id, false);
    let mut out = Vec::new();
    for i in 0..MAX_TOOL_CALLS_PER_STEP {
        stream
            .handle(&mut out, &start(format!("private-{i}"), "read".into()))
            .unwrap();
    }
    assert_eq!(stream.calls.len(), MAX_TOOL_CALLS_PER_STEP);
    assert!(stream
        .handle(&mut out, &start("extra".into(), "read".into()))
        .is_err());
    assert_eq!(records(&out).last().unwrap()["type"], "error");
    assert!(!String::from_utf8(out).unwrap().contains("private-"));

    let mut stream = Stream::new(session_id, false);
    let mut out = Vec::new();
    stream.input_bytes = MAX_TOOL_INPUT_BYTES - 2; // One empty object still fits.
    let id = "x".repeat(MAX_TOOL_IDENTITY_BYTES);
    stream
        .handle(&mut out, &start(id.clone(), id.clone()))
        .unwrap();
    assert_eq!(stream.input_bytes, MAX_TOOL_INPUT_BYTES);
    assert!(stream
        .handle(&mut out, &start("extra".into(), "read".into()))
        .is_err());
    for event in [
        start(format!("{id}x"), "read".into()),
        start("id".into(), format!("{id}x")),
    ] {
        let mut out = Vec::new();
        assert!(Stream::new(session_id, false)
            .handle(&mut out, &event)
            .is_err());
        assert_eq!(records(&out).last().unwrap()["type"], "error");
        assert!(!String::from_utf8(out).unwrap().contains(&id));
    }
}

#[test]
fn failed_stream_flushes_only_eligible_parent_text_without_a_step_receipt() {
    for (error, visible) in [
        (
            ProviderError::Transport {
                message: "lost connection".into(),
            },
            true,
        ),
        (
            ProviderError::Decode {
                message: "invalid event".into(),
            },
            true,
        ),
        (ProviderError::SchemaEnforcementFailed, false),
    ] {
        let session_id = Uuid::new_v4();
        let message_id = Uuid::new_v4();
        let mut stream = Stream::new(session_id, false);
        let mut out = Vec::new();
        for event in [
            AgentEvent::TextDelta {
                session_id,
                message_id,
                delta: "fragment".into(),
            },
            AgentEvent::ReasoningDelta {
                session_id,
                message_id,
                delta: "private reasoning".into(),
            },
            AgentEvent::TextDelta {
                session_id: Uuid::new_v4(),
                message_id,
                delta: "private child".into(),
            },
        ] {
            stream.handle(&mut out, &event).unwrap();
        }
        stream
            .turn_failed(&mut out, &AgentError::Provider(error), false)
            .unwrap();
        let rows = records(&out);
        assert_eq!(rows[0]["type"], "step_start");
        assert_eq!(rows.len(), 2 + usize::from(visible));
        if visible {
            assert_eq!(rows[1]["type"], "text");
            assert_eq!(rows[1]["part"]["text"], "fragment");
        }
        assert_eq!(rows.last().unwrap()["error"]["type"], "provider");
        let raw = String::from_utf8(out).unwrap();
        assert!(!raw.contains("private"));
        assert_eq!(raw.contains("fragment"), visible);
    }
}
