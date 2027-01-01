use super::*;
use crate::app::ReviewedDecline;

async fn requested(sink: &RecordingSink) -> String {
    match wait_for_event(
        sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .unwrap()
    {
        AgentEvent::PermissionRequested { request } => request.id.to_string(),
        _ => panic!("expected a permission request"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_feedback_is_one_explicit_refusal_in_the_call_result_not_an_approval_or_a_second_turn(
) {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("draft.txt", "not written\n")),
        ScriptedTurn::new(text_turn("Understood.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let settings = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let session = runtime
        .send_prompt("compose a draft")
        .await
        .unwrap()
        .session_id;
    let id = requested(&sink).await;
    let check = "can_deny_permission_with_feedback";
    let deny = "deny_permission_with_feedback";
    let probe = json!({"requestId":id,"sessionId":session});
    let args = |value: &str| json!({"requestId":id,"sessionId":session,"feedback":value});
    let guidance = "keep the draft in memory";
    // A tool that supports a refusal note need not be a batch read.
    assert_eq!(
        invoke_ipc(
            &main,
            "reply_permission",
            json!({
                "requestId":id, "decision":"deny", "reviewedSessionId":session,
            })
        ),
        Ok(json!(false))
    );
    assert_eq!(invoke_ipc(&main, check, probe.clone()), Ok(json!(true)));
    assert!(invoke_ipc(&settings, check, probe.clone()).is_err());
    assert!(invoke_ipc(&settings, deny, args(guidance)).is_err());
    for mut invalid in [
        args(" "),
        args("line\nline"),
        args(&"界".repeat(180)),
        args("do not print desktop-test-key"),
        args("a\u{202e}b"),
    ] {
        assert_eq!(invoke_ipc(&main, deny, invalid.clone()), Ok(json!(false)));
        invalid["feedback"] = json!(guidance);
        invalid["sessionId"] = json!(Uuid::new_v4());
        assert_eq!(invoke_ipc(&main, deny, invalid), Ok(json!(false)));
    }
    // A protected value saved after paint must not reach the provider.
    fixture
        .paths
        .auth_store()
        .save_api_key("unused", "changed-after-display")
        .unwrap();
    assert_eq!(
        invoke_ipc(&main, deny, args("use changed-after-display instead")),
        Ok(json!(false))
    );
    assert!(runtime.check_permission_pending(&id).await.unwrap());
    assert_eq!(invoke_ipc(&main, deny, args(guidance)), Ok(json!(true)));
    assert_eq!(invoke_ipc(&main, check, probe), Ok(json!(false)));
    assert_eq!(
        invoke_ipc(&main, deny, args("second note")),
        Ok(json!(false))
    );
    assert!(matches!(
        wait_for_turn_finished(&sink, session, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            steps: 2,
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert!(!fixture.workspace.join("draft.txt").exists());
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].contains(guidance));
    assert_eq!(requests[1].matches(guidance).count(), 1);
    assert!(requests[1].contains("permission denied"));
    for hidden in ["second note", "desktop-test-key", "changed-after-display"] {
        assert!(!requests[1].contains(hidden));
    }
    let events = sink.events();
    let decisions = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::PermissionResolved { decision, .. } => Some(*decision),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(decisions, [PermissionDecision::Deny]);
    assert!(runtime.pending_permissions().await.is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_feedback_cannot_follow_a_background_turn_a_replaced_document_or_cancellation() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(write_tool_turn(
        "draft.txt",
        "must not run",
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session = runtime
        .send_prompt("test approval")
        .await
        .unwrap()
        .session_id;
    let owner = session.to_string();
    let id = requested(&sink).await;
    assert!(runtime.permission_feedback(&id, &owner, None).await);
    assert!(
        !runtime
            .permission_feedback("bad", &owner, Some("do not send"))
            .await
    );
    let other = runtime.new_session().await.unwrap().session.id;
    assert!(!runtime.permission_feedback(&id, &owner, None).await);
    assert!(
        !runtime
            .permission_feedback(&id, &owner, Some("background"))
            .await
    );
    assert!(
        !runtime
            .permission_feedback(&id, &other.to_string(), Some("other"))
            .await
    );
    runtime.load_session(&owner).await.unwrap();
    assert!(runtime.permission_feedback(&id, &owner, None).await);
    runtime.disconnect_reviews(false);
    assert!(!runtime.permission_feedback(&id, &owner, None).await);
    assert!(
        !runtime
            .permission_feedback(&id, &owner, Some("reloaded"))
            .await
    );
    assert!(runtime.check_permission_pending(&id).await.unwrap());
    assert!(runtime.cancel_turn().await.unwrap());
    assert!(!runtime.permission_feedback(&id, &owner, Some("late")).await);
    assert!(matches!(
        wait_for_turn_finished(&sink, session, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    assert!(!fixture.workspace.join("draft.txt").exists());
    assert_eq!(non_title_requests(&provider).len(), 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}

fn paired_queries(first: &str, second: &str) -> Vec<String> {
    let args = |name: &str| match name {
        "read" => json!({"path":"demo.txt"}),
        "list" => json!({}),
        "glob" => json!({"pattern":"*.txt"}),
        "grep" => json!({"pattern":"sample"}),
        _ => panic!("unexpected query"),
    };
    let mut frames = tool_use_turn("query-a", first, &args(first));
    let second = tool_use_turn("query-b", second, &args(second));
    frames.splice(
        4..4,
        second[1..4]
            .iter()
            .map(|frame| frame.replace(r#""index":0"#, r#""index":1"#)),
    );
    frames
}

async fn deny_pair(name: &str, second: &str, reviewed: Option<ReviewedDecline>, count: usize) {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(paired_queries(name, second)),
        ScriptedTurn::new(text_turn("Done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::write(fixture.workspace.join("demo.txt"), "sample text").unwrap();
    std::fs::create_dir_all(fixture.paths.global_config.parent().unwrap()).unwrap();
    std::fs::write(
        &fixture.paths.global_config,
        "[permissions]\nread = 'ask'\nglob = 'ask'\ngrep = 'ask'\n",
    )
    .unwrap();
    let (runtime, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let settings = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let session = runtime
        .send_prompt("inspect examples")
        .await
        .unwrap()
        .session_id;
    let id = requested(&sink).await;
    wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::ToolCallStarted { call_id, .. } if call_id == "query-b"),
        EVENT_TIMEOUT,
    ).await.unwrap();
    let cmd = "reply_permission";
    let mut args = json!({"requestId":id,"decision":"deny","reviewedSessionId":session});
    let mut step = args.clone();
    step["denyStepReads"] = json!(true);
    if matches!(reviewed, Some(ReviewedDecline::DenyStepReads)) {
        args = step.clone();
    }
    assert!(invoke_ipc(&settings, cmd, args.clone()).is_err());
    for invalid in [
        json!({"requestId":id,"decision":"deny","denyStepReads":true}),
        json!({"requestId":id,"decision":"allow","denyStepReads":true}),
        json!({"requestId":id,"decision":"deny","denyStepReads":false,"reviewedSessionId":session}),
    ] {
        assert_eq!(invoke_ipc(&main, cmd, invalid), Ok(json!(false)));
    }
    let probe = "can_deny_permission_with_feedback";
    let batch = json!({"requestId":id,"sessionId":session,"reviewedBatch":true});
    assert!(invoke_ipc(&settings, probe, batch.clone()).is_err());
    assert_eq!(
        invoke_ipc(&main, probe, json!({"requestId":id,"sessionId":session})),
        Ok(json!(true))
    );
    // List uses the same Read action and supports a note, but does not
    // participate in query batches. A forged reviewed write must not claim it.
    for _ in 0..2 {
        assert_eq!(
            invoke_ipc(&main, probe, batch.clone()),
            Ok(json!(name != "list"))
        );
    }
    if name == "list" {
        assert_eq!(invoke_ipc(&main, cmd, step.clone()), Ok(json!(false)));
        assert_eq!(invoke_ipc(&main, cmd, args.clone()), Ok(json!(false)));
    }
    for (key, value) in [
        ("requestId", json!("malformed")),
        ("requestId", json!(Uuid::new_v4())),
        ("reviewedSessionId", json!(Uuid::nil())),
        ("reviewedSessionId", json!(Uuid::new_v4())),
        ("reviewedSessionId", json!(session.simple().to_string())),
        ("decision", json!("allow")),
        ("decision", json!("allow_always")),
        ("automatic", json!(true)),
    ] {
        let mut invalid = args.clone();
        invalid[key] = value;
        assert_eq!(invoke_ipc(&main, cmd, invalid), Ok(json!(false)));
    }
    for action in [ReviewedDecline::Deny, ReviewedDecline::DenyStepReads] {
        let visible = std::cell::Cell::new(true);
        assert!(
            !runtime
                .reviewed_decline(&id, &session.to_string(), action, || visible.replace(false))
                .await
        );
    }
    if name == "read" {
        runtime.new_session().await.unwrap();
        assert_eq!(invoke_ipc(&main, probe, batch.clone()), Ok(json!(false)));
        assert_eq!(invoke_ipc(&main, cmd, step.clone()), Ok(json!(false)));
        assert_eq!(invoke_ipc(&main, cmd, args.clone()), Ok(json!(false)));
        runtime.load_session(&session.to_string()).await.unwrap();
    }
    assert!(runtime.check_permission_pending(&id).await.unwrap());
    if reviewed.is_some() {
        assert_eq!(invoke_ipc(&main, cmd, args.clone()), Ok(json!(true)));
    } else {
        assert_eq!(
            invoke_ipc(&main, cmd, json!({"requestId":id, "decision":"deny"})),
            Ok(json!(true))
        );
    }
    if count == 2 {
        let second = wait_for_event(
            &sink,
            |event| matches!(event, AgentEvent::PermissionRequested {request} if request.id.to_string()!=id),
            EVENT_TIMEOUT,
        ).await.unwrap();
        let AgentEvent::PermissionRequested { request } = second else {
            unreachable!()
        };
        assert_eq!(invoke_ipc(&main, cmd, step.clone()), Ok(json!(false)));
        assert!(runtime
            .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
            .await
            .unwrap());
    }
    assert_eq!(invoke_ipc(&main, probe, batch), Ok(json!(false)));
    assert_eq!(invoke_ipc(&main, cmd, args), Ok(json!(false)));
    assert!(matches!(
        wait_for_turn_finished(&sink, session, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            steps: 2,
            ..
        }
    ));
    let events = sink.events();

    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::PermissionRequested { .. }))
            .count(),
        count
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                AgentEvent::PermissionResolved {
                    decision: PermissionDecision::Deny,
                    ..
                }
            ))
            .count(),
        count
    );
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].matches("permission denied").count(), 2);
    assert!(!requests[1].contains("sample text"));
    assert!(runtime.pending_permissions().await.is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_reviewed_decline_finishes_queued_duplicate_tool_queries() {
    for name in ["read", "glob", "grep"] {
        deny_pair(name, name, Some(ReviewedDecline::Deny), 1).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_read_denial_keeps_the_next_request_for_review() {
    deny_pair("read", "read", None, 2).await;
    deny_pair("list", "list", None, 2).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_explicit_step_denial_reaches_other_waiting_file_queries() {
    deny_pair("read", "glob", Some(ReviewedDecline::Deny), 2).await;
    for (first, second) in [("read", "glob"), ("glob", "grep"), ("grep", "read")] {
        deny_pair(first, second, Some(ReviewedDecline::DenyStepReads), 1).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_rule_preview_requires_the_exact_live_tool_and_never_replies_to_it() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(write_tool_turn(
        "draft.txt",
        "must not run",
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let settings = WebviewWindowBuilder::new(&app, "settings", Default::default())
        .build()
        .unwrap();
    let session = runtime.send_prompt("test review").await.unwrap().session_id;
    let owner = session.to_string();
    let id = requested(&sink).await;
    let displayed = runtime.pending_permissions().await.pop().unwrap();
    let command = "preview_permission_rule";
    let args = json!({"requestId":id,"sessionId":session,"action":displayed.action,"target":displayed.target});
    let pattern = opencode_core::permission::engine::allow_always_pattern(&displayed.target);
    let expected = Ok(json!(format!("{pattern:?}")));
    assert!(invoke_ipc(&settings, command, args.clone()).is_err());
    for _ in 0..2 {
        assert_eq!(invoke_ipc(&main, command, args.clone()), expected);
        assert!(runtime.check_permission_pending(&id).await.unwrap());
    }
    for (key, value) in [
        ("requestId", json!(Uuid::new_v4())),
        ("requestId", json!("missing")),
        ("sessionId", json!(Uuid::new_v4())),
        ("sessionId", json!(session.simple().to_string())),
        ("action", json!("read")),
        ("target", json!("ignored")),
        ("target", json!("[hidden]")),
    ] {
        let mut other = args.clone();
        other[key] = value;
        assert_eq!(invoke_ipc(&main, command, other), Ok(Value::Null));
    }
    let visible = std::cell::Cell::new(true);
    assert!(runtime
        .preview_permission_rule(&id, &owner, displayed.action, &displayed.target, || visible
            .replace(false))
        .await
        .is_none());
    runtime.new_session().await.unwrap();
    assert_eq!(invoke_ipc(&main, command, args.clone()), Ok(Value::Null));
    runtime.load_session(&owner).await.unwrap();
    assert_eq!(invoke_ipc(&main, command, args.clone()), expected);
    fixture
        .paths
        .auth_store()
        .save_api_key("unused", "draft.txt")
        .unwrap();
    assert_eq!(invoke_ipc(&main, command, args.clone()), Ok(Value::Null));
    assert!(runtime.check_permission_pending(&id).await.unwrap());
    assert!(runtime.cancel_turn().await.unwrap());
    assert_eq!(invoke_ipc(&main, command, args), Ok(Value::Null));
    assert!(matches!(
        wait_for_turn_finished(&sink, session, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    assert!(!fixture.workspace.join("draft.txt").exists());
    assert_eq!(non_title_requests(&provider).len(), 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}
