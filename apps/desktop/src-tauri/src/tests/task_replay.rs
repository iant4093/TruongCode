use super::*;
use opencode_integrations::env_secrets::EnvSecretStore;
use opencode_storage::repository::SqliteRepository;

fn append_pair(repo: &SqliteRepository, session: Uuid, at: i64, label: &str, failed: bool) -> Uuid {
    let call = Message::new(
        session,
        Role::Assistant,
        vec![MessagePart::tool_call(
            "plan",
            "todowrite",
            json!({"todos":[
                {"content":label,"status":"in_progress","id":"remote-id","unknown":"field-copy"},
                {"content":"Review code","status":"pending"}
            ]}),
        )],
        at,
    );
    let result = Message::new(
        session,
        Role::Tool,
        vec![MessagePart::tool_result(
            "plan",
            "todowrite",
            "result copy",
            failed,
            false,
        )],
        at + 1,
    );
    repo.append_message(&call).unwrap();
    repo.append_message(&result).unwrap();
    result.id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_sends_only_checked_current_tasks_to_the_workbench_and_keeps_the_original_records() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session.id;
    let repo =
        SqliteRepository::open(opencode_tui::runtime::database_path(&fixture.paths)).unwrap();
    append_pair(&repo, session, 1, "superseded", false);
    let result = append_pair(&repo, session, 3, "current-stage", false);
    append_pair(&repo, session, 5, "failed task", true);
    let summary = "What changed\n\n## Current todo list\n- [pending] legacy (id: raw-record)";
    repo.append_message(&Message::new(
        session,
        Role::User,
        vec![MessagePart::compaction(summary, result)],
        7,
    ))
    .unwrap();
    let history = repo.load_messages(session).unwrap();
    let snapshot = runtime.snapshot().await.unwrap();
    let detail = runtime.load_session(&session.to_string()).await.unwrap();
    assert_eq!(snapshot.messages, detail.messages);
    let view = serde_json::to_string(&detail.messages).unwrap();
    for hidden in [
        "superseded",
        "failed task",
        "raw-record",
        "remote-id",
        "field-copy",
        "result copy",
        "legacy",
    ] {
        assert!(!view.contains(hidden), "unexpected: {hidden}");
    }
    assert!(
        view.contains("current-stage")
            && view.contains("Review code")
            && view.contains("What changed")
    );
    assert!(
        matches!(&detail.messages[2].parts[0],MessagePart::ToolCall{arguments,..} if arguments["todos"][0]["id"]=="1")
    );

    // A label can become sensitive after a credential update. Check both
    // state restoration paths every time with fresh active workspace values.
    runtime
        .set_env_secret(crate::dto::EnvSecretInputDto {
            name: "BUILD_VALUE".into(),
            scope: "project".into(),
            value: "current-stage".into(),
            workspace_path: None,
        })
        .await
        .unwrap();
    let snapshot = runtime.snapshot().await.unwrap();
    let detail = runtime.load_session(&session.to_string()).await.unwrap();
    for public in [&snapshot.messages, &detail.messages] {
        let view = serde_json::to_string(public).unwrap();
        assert!(
            !view.contains("current-stage")
                && !view.contains("Review code")
                && !view.contains("superseded")
        );
        assert!(view.contains("What changed"));
    }
    assert_eq!(repo.load_messages(session).unwrap(), history);
    let full = runtime
        .export_session_json(Some(&session.to_string()))
        .await
        .unwrap();
    assert!(full.contains("remote-id") && full.contains("result copy"));
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replay_never_reintroduces_protected_ids_or_an_older_task_when_credential_lookup_fails() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.unwrap().session.id;
    let repo =
        SqliteRepository::open(opencode_tui::runtime::database_path(&fixture.paths)).unwrap();
    append_pair(&repo, session, 1, "previous", false);
    append_pair(&repo, session, 3, "desktop-test-key", false);
    let view = serde_json::to_string(&runtime.snapshot().await.unwrap().messages).unwrap();
    for hidden in ["desktop-test-key", "previous", "remote-id", "Review code"] {
        assert!(!view.contains(hidden));
    }
    append_pair(&repo, session, 5, "visible", false);
    assert!(
        serde_json::to_string(&runtime.snapshot().await.unwrap().messages)
            .unwrap()
            .contains("visible")
    );
    let store = EnvSecretStore::from_paths(&fixture.paths);
    std::fs::write(store.path(), b"{").unwrap();
    let view = serde_json::to_string(&runtime.snapshot().await.unwrap().messages).unwrap();
    for hidden in [
        "desktop-test-key",
        "previous",
        "visible",
        "remote-id",
        "Review code",
    ] {
        assert!(!view.contains(hidden));
    }
    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_task_text_is_checked_before_the_first_native_event_and_saved_call() {
    let provider=MockProvider::start(vec![
        ScriptedTurn::new(tool_use_turn("private","todowrite",&json!({"todos":[{"content":"desktop-test-key","status":"pending"}]}))),
        ScriptedTurn::new(tool_use_turn("safe","todowrite",&json!({"todos":[{"content":"Review code","status":"in_progress","ignored":"discard-field"}]}))),
        ScriptedTurn::new(text_turn("Complete"))
    ]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session = runtime.send_prompt("plan").await.unwrap().session_id;
    wait_for_turn_finished(&sink, session, EVENT_TIMEOUT).await;
    let events = sink.events();
    let stored = runtime
        .export_session_json(Some(&session.to_string()))
        .await
        .unwrap();
    for hidden in ["desktop-test-key", "discard-field"] {
        assert!(!format!("{events:?}").contains(hidden));
        assert!(!stored.contains(hidden));
    }
    assert!(events.iter().any(|e|matches!(e,AgentEvent::ToolCallCompleted{call_id,is_error:true,..} if call_id=="private")));
    assert!(events.iter().any(|e|matches!(e,AgentEvent::TodoListUpdated{todos,..} if todos.len()==1 && todos[0].content=="Review code")));
    assert!(stored.contains("Review code"));
    runtime.shutdown().await;
}
