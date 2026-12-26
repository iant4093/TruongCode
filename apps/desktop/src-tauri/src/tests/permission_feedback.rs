use super::*;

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
