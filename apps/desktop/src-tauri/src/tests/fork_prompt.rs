use super::*;
use crate::dto::SessionDto;
use opencode_storage::repository::SqliteRepository;

fn selection(workspace: &str, row: &SessionDto, message: Option<&Message>) -> Value {
    json!({"workspace":workspace,"session_id":row.id,"session_created_at":row.created_at,
        "message_id":message.map(|m|m.id),"message_created_at":message.map(|m|m.created_at)})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_prompt_ipc_stages_exact_audio_and_full_copy_only_after_a_main_window_review() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    app.manage(runtime.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "other", Default::default())
        .build()
        .unwrap();
    let row = runtime.new_session().await.unwrap().session;
    let workspace = workspace_key(&fixture.workspace);
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let selected = Message::new(
        row.id,
        Role::User,
        vec![MessagePart::text("Transcribe"), recordings::part()],
        100,
    );
    let prefix = [
        Message::text(row.id, Role::User, "First", 90),
        Message::text(row.id, Role::Assistant, "Answered", 91),
    ];
    for item in &prefix {
        db.append_message(item).unwrap();
    }
    db.append_message(&selected).unwrap();
    db.append_message(&Message::text(row.id, Role::Assistant, "Unrelated", 101))
        .unwrap();
    let before = db.load_messages(row.id).unwrap();
    let owner = db.get_session(row.id).unwrap().unwrap();
    let count = db.list_sessions().unwrap().len();
    let request = selection(&workspace, &row, Some(&selected));
    let prepare =
        |request: &Value| invoke_ipc(&main, "prepare_session_fork", json!({"request":request}));
    let confirm =
        |ticket: &Value| invoke_ipc(&main, "confirm_session_fork", json!({"ticket":ticket}));
    let discard =
        |ticket: &Value| invoke_ipc(&main, "discard_session_fork", json!({"ticket":ticket}));
    let prepared = prepare(&request).unwrap();
    assert_eq!(prepared["copied_messages"], 2);
    assert_eq!(prepared["prompt"], serde_json::to_value(&selected).unwrap());
    assert_eq!(prepared.as_object().unwrap().len(), 3);
    let ticket = &prepared["ticket"];
    for command in [
        "prepare_session_fork",
        "discard_session_fork",
        "confirm_session_fork",
    ] {
        assert!(invoke_ipc(&other, command, json!({"request":request,"ticket":ticket})).is_err());
    }
    assert!(confirm(&json!(Uuid::new_v4())).is_err());
    discard(&json!(Uuid::new_v4())).unwrap();
    assert_eq!(db.list_sessions().unwrap().len(), count);
    let view = confirm(ticket).unwrap();
    let fork: Uuid = serde_json::from_value(view["session"]["id"].clone()).unwrap();
    assert_ne!(fork, row.id);
    assert!(confirm(ticket).is_err());
    assert_eq!(
        view["session"]["fork_origin"],
        json!({"session_id":row.id,
        "boundary":{"type":"before","message_id":selected.id},"copied_messages":2})
    );
    let copied = db.load_messages(fork).unwrap();
    assert_eq!(copied.len(), 2);
    for (item, source) in copied.iter().zip(&prefix) {
        assert_ne!(item.id, source.id);
        assert_eq!(item.session_id, fork);
        assert_eq!(item.parts, source.parts);
    }
    assert!(!view.to_string().contains("Transcribe"));
    assert!(prepare(&request).is_err());
    runtime.load_session(&row.id.to_string()).await.unwrap();
    let full = selection(&workspace, &row, None);
    let first = prepare(&request).unwrap();
    let next = prepare(&full).unwrap();
    assert!(confirm(&first["ticket"]).is_err());
    discard(&first["ticket"]).unwrap();
    assert_eq!(next["copied_messages"], 4);
    assert!(next["prompt"].is_null());
    let full_copy = confirm(&next["ticket"]).unwrap();
    assert_eq!(full_copy["messages"].as_array().unwrap().len(), 4);
    assert_eq!(
        full_copy["session"]["fork_origin"]["boundary"]["type"],
        "through"
    );
    runtime.load_session(&row.id.to_string()).await.unwrap();
    let first = prepare(&selection(&workspace, &row, Some(&prefix[0]))).unwrap();
    let empty = confirm(&first["ticket"]).unwrap();
    assert_eq!(empty["session"]["fork_origin"]["copied_messages"], 0);
    assert_eq!(
        empty["session"]["fork_origin"]["boundary"]["message_id"],
        json!(prefix[0].id)
    );
    assert_eq!(empty["messages"], json!([]));
    assert_eq!(db.list_sessions().unwrap().len(), count + 3);
    assert_eq!(db.load_messages(row.id).unwrap(), before);
    assert_eq!(db.get_session(row.id).unwrap().unwrap(), owner);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn classic_fork_preserves_the_displayed_question_on_refusal_and_when_copying_another_chat() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn(
            "toolu_fork_question",
            &two_question_args(),
        )),
        ScriptedTurn::new(text_turn("Continued after the fork.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let questions = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(questions.clone()));
    let (runtime, sink) = start_runtime_with_questions(&fixture, broker).await;
    let idle = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let message = Message::text(idle.id, Role::User, "Idle chat", 1);
    db.append_message(&message).unwrap();
    let active = runtime.new_session().await.unwrap().session;
    runtime.send_prompt("Ask before continuing").await.unwrap();
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let count = db.list_sessions().unwrap().len();
    let before = db.load_messages(active.id).unwrap();
    let current = active.id.to_string();
    let busy = "Turn is running in this session. Stop it first, then fork.";

    for target in [None, Some(current.as_str())] {
        assert_eq!(runtime.fork_session(target).await.unwrap_err(), busy);
    }
    for invalid in [String::from("bad id"), Uuid::new_v4().to_string()] {
        assert!(runtime.fork_session(Some(&invalid)).await.is_err());
    }
    let unchanged = runtime.bootstrap().await.unwrap();
    assert!(unchanged.busy);
    assert_eq!(unchanged.session.unwrap().id, active.id);
    assert_eq!(db.list_sessions().unwrap().len(), count);
    assert_eq!(runtime.pending_questions(), pending);
    assert_eq!(db.load_messages(active.id).unwrap(), before);

    let opened = runtime
        .fork_session(Some(&idle.id.to_string()))
        .await
        .unwrap();
    let copy = opened.session.unwrap();
    assert_ne!(copy.id, idle.id);
    assert_ne!(copy.id, active.id);
    assert!(!opened.busy);
    assert_eq!(opened.running_session_ids, std::slice::from_ref(&current));
    assert_eq!(db.list_sessions().unwrap().len(), count + 1);
    assert_eq!(db.load_messages(idle.id).unwrap(), [message]);
    assert_eq!(opened.messages.len(), 1);
    assert_eq!(opened.messages[0].session_id, copy.id);
    assert_eq!(
        runtime.fork_session(Some(&current)).await.unwrap_err(),
        busy
    );
    assert_eq!(runtime.pending_questions(), pending);
    assert!(questions.resolved().is_empty());
    assert_eq!(non_title_requests(&provider).len(), 1);

    let resolved = runtime
        .answer_question(&pending[0].id.to_string(), &two_question_answers())
        .await
        .unwrap();
    assert_eq!(resolved.status, QuestionResolution::Answered);
    assert!(matches!(
        wait_for_turn_finished(&sink, active.id, EVENT_TIMEOUT).await,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert_eq!(non_title_requests(&provider).len(), 2);
    assert_eq!(
        runtime.bootstrap().await.unwrap().session.unwrap().id,
        copy.id
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_prompt_rejects_malformed_private_and_stale_requests_without_partial_sessions() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, _) = start_runtime(&fixture).await;
    app.manage(runtime.clone());
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let row = runtime.new_session().await.unwrap().session;
    let workspace = workspace_key(&fixture.workspace);
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let mut prefix = Message::text(row.id, Role::User, "Prefix", 100);
    let message = Message::text(row.id, Role::User, "Eligible", 100);
    db.append_message(&prefix).unwrap();
    db.append_message(&message).unwrap();
    let prepare =
        |request: &Value| invoke_ipc(&main, "prepare_session_fork", json!({"request":request}));
    let confirm = |review: &Value| {
        invoke_ipc(
            &main,
            "confirm_session_fork",
            json!({"ticket":review["ticket"]}),
        )
    };
    let good = selection(&workspace, &row, Some(&message));
    for key in ["message_id", "message_created_at"] {
        let mut invalid = selection(&workspace, &row, None);
        invalid.as_object_mut().unwrap().remove(key);
        assert!(prepare(&invalid).is_err());
    }
    for (key, bad) in [
        ("message_id", Value::Null),
        ("message_created_at", Value::Null),
        ("session_id", json!(Uuid::new_v4())),
        ("session_created_at", json!(row.created_at + 1)),
        ("workspace", json!("other")),
        ("message_created_at", json!(101)),
        ("message_id", json!(Uuid::new_v4())),
        ("path", json!("ignored")),
    ] {
        let mut invalid = good.clone();
        invalid[key] = bad;
        assert!(prepare(&invalid).is_err());
    }
    for (role, text) in [
        (Role::User, " /goal private"),
        (Role::User, "!echo private"),
        (Role::User, "desktop-test-key"),
        (Role::Assistant, "private"),
        (Role::Tool, "private"),
        (Role::User, "<background-result>private"),
    ] {
        let invalid = Message::text(row.id, role, text, 102);
        db.append_message(&invalid).unwrap();
        let error = prepare(&selection(&workspace, &row, Some(&invalid))).unwrap_err();
        assert!(!error.to_string().contains(text));
    }
    let count = db.list_sessions().unwrap().len();
    let old = prepare(&good).unwrap();
    invoke_ipc(
        &main,
        "discard_session_fork",
        json!({"ticket":old["ticket"]}),
    )
    .unwrap();
    assert!(confirm(&old).is_err());
    let old = prepare(&good).unwrap();
    runtime.disconnect_reviews(false);
    assert!(confirm(&old).is_err());
    let old = prepare(&good).unwrap();
    runtime.switch_mode(AgentMode::Plan).await.unwrap();
    runtime.switch_mode(AgentMode::Build).await.unwrap();
    assert!(confirm(&old).is_err());
    let old = prepare(&good).unwrap();
    db.set_session_archived(row.id, true).unwrap();
    assert!(confirm(&old).is_err());
    assert!(prepare(&selection(&workspace, &row, None)).is_err());
    db.set_session_archived(row.id, false).unwrap();
    let old = prepare(&good).unwrap();
    prefix.parts = vec![MessagePart::text("Was rewritten")];
    db.upsert_message(&prefix).unwrap();
    assert!(confirm(&old).is_err());
    let full = selection(&workspace, &row, None);
    let old = prepare(&full).unwrap();
    db.append_message(&Message::text(row.id, Role::Assistant, "later", 103))
        .unwrap();
    assert!(confirm(&old).is_err());
    assert_eq!(db.list_sessions().unwrap().len(), count);
    assert_eq!(
        runtime.bootstrap().await.unwrap().session.unwrap().id,
        row.id
    );
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test]
async fn fork_prompt_and_classic_actions_preserve_live_plan_across_an_external_mode_change() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let workspace = workspace_key(&fixture.workspace);
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let message = Message::text(row.id, Role::User, "Inspect", 10);
    db.append_message(&message).unwrap();
    for action in 0..3 {
        runtime.load_session(&row.id.to_string()).await.unwrap();
        runtime.switch_mode(AgentMode::Plan).await.unwrap();
        assert_eq!(
            db.get_session(row.id).unwrap().unwrap().mode,
            AgentMode::Plan
        );
        // A concurrent client may enable editing on the stored original.
        // This window's live Plan selection still owns its new fork.
        db.update_session_mode(row.id, AgentMode::Build).unwrap();
        assert_eq!(runtime.bootstrap().await.unwrap().mode, AgentMode::Plan);
        assert_eq!(
            db.get_session(row.id).unwrap().unwrap().mode,
            AgentMode::Build
        );
        let copy = match action {
            0 => runtime.fork_session(None).await.unwrap(),
            1 => runtime
                .fork_session_from_message(&row.id.to_string(), &message.id.to_string())
                .await
                .unwrap(),
            _ => {
                let request =
                    serde_json::from_value(selection(&workspace, &row, Some(&message))).unwrap();
                let ticket = runtime.prepare_session_fork(request).await.unwrap().ticket;
                runtime.confirm_session_fork(ticket).await.unwrap()
            }
        };
        assert_eq!(copy.mode, AgentMode::Plan);
        assert_eq!(copy.session.unwrap().mode, AgentMode::Plan);
    }
    assert_eq!(
        db.get_session(row.id).unwrap().unwrap().mode,
        AgentMode::Build
    );
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}
