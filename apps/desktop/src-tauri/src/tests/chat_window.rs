use super::*;
use crate::{chat_window, settings_window};
use tauri::ipc::InvokeResponseBody;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_chat_is_bound_to_one_primary_and_never_invokes_workbench_commands() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let sink = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(runtime.clone());
    let first = runtime.new_session().await.unwrap().session;
    let here = workspace_key(&fixture.workspace);
    let repository =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    repository
        .append_message(&Message::text(first.id, Role::User, "original question", 1))
        .unwrap();
    let open = |id: Uuid, created: i64, project: &str| {
        invoke_ipc(
            &main,
            "open_chat_window",
            json!({
                "sessionId":id,"workspacePath":project,"createdAt":created,
            }),
        )
    };
    assert!(open(first.id, first.created_at + 1, &here).is_err());
    assert!(open(first.id, first.created_at, "/foreign").is_err());
    assert_eq!(app.webview_windows().len(), 1);
    open(first.id, first.created_at, &here).unwrap();
    open(first.id, first.created_at, &here).unwrap();
    assert_eq!(app.webview_windows().len(), 2);
    let child = app
        .webview_windows()
        .into_values()
        .find(|w| chat_window::is_label(w.label()))
        .unwrap();
    assert!(!child.label().contains(&first.id.simple().to_string()));
    let second = runtime.new_session().await.unwrap().session;
    repository
        .append_message(&Message::text(
            second.id,
            Role::User,
            "private other chat",
            2,
        ))
        .unwrap();
    assert!(open(first.id, first.created_at, &here).is_err());
    open(second.id, second.created_at, &here).unwrap();
    assert_eq!(app.webview_windows().len(), 3);
    let read = || {
        invoke_ipc(
            &child,
            "read_chat_window",
            json!({"sessionId":second.id,"label":"main"}),
        )
    };
    let snapshot = read().unwrap();
    assert_eq!(snapshot["session_id"], first.id.to_string());
    assert_eq!(snapshot["created_at"], first.created_at);
    assert_eq!(snapshot["messages"][0]["text"], "original question");
    assert_eq!(snapshot["busy"], false);
    assert!(snapshot.get("workspace_path").is_none());
    assert!(!snapshot.to_string().contains("private other chat"));
    assert!(!snapshot.to_string().contains("parts"));
    for cmd in [
        "bootstrap",
        "send_prompt",
        "reply_permission",
        "delete_session",
        "open_chat_window",
        "terminal_open",
        "get_settings_overview",
        "subscribe_settings_window",
        "read_image_attachment",
        "worktree_create",
        "remote_start",
        "read_clipboard_text",
        "install_update",
    ] {
        assert_eq!(
            invoke_ipc(&child, cmd, json!({})).unwrap_err(),
            "This command is unavailable from this window.",
            "{cmd}"
        );
    }
    let fake = WebviewWindowBuilder::new(
        &app,
        "chat-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        Default::default(),
    )
    .build()
    .unwrap();
    assert!(invoke_ipc(&fake, "read_chat_window", json!({})).is_err());
    assert!(invoke_ipc(&fake, "chat_window_control", json!({"control":"close"})).is_err());
    let settings = WebviewWindowBuilder::new(&app, settings_window::LABEL, Default::default())
        .build()
        .unwrap();
    let browser = WebviewWindowBuilder::new(&app, "browser-7", Default::default())
        .build()
        .unwrap();
    for other in [&main, &settings, &browser] {
        for cmd in [
            "read_chat_window",
            "subscribe_chat_window",
            "chat_window_control",
        ] {
            assert_eq!(
                invoke_ipc(other, cmd, json!({})).unwrap_err(),
                "This command is unavailable from this window."
            );
        }
    }
    assert_eq!(
        invoke_ipc(
            &child,
            "chat_window_control",
            json!({"control":"workbench"})
        )
        .unwrap(),
        true
    );
    assert!(invoke_ipc(&child, "chat_window_control", json!({"control":"destroy"})).is_err());
    assert_eq!(
        runtime.bootstrap().await.unwrap().session.unwrap().id,
        second.id
    );
    runtime
        .set_session_archived(&first.id.to_string(), true)
        .await
        .unwrap();
    assert_eq!(read().unwrap_err(), chat_window::UNAVAILABLE);
    runtime
        .set_session_archived(&first.id.to_string(), false)
        .await
        .unwrap();
    assert!(read().is_ok());
    repository
        .move_session_to_workspace(first.id, "/different")
        .unwrap();
    assert_eq!(read().unwrap_err(), chat_window::UNAVAILABLE);
    chat_window::disconnect(app.handle());
    assert!(read().is_err());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_chat_notices_are_content_free_coalesced_and_limited_to_the_owned_session() {
    let (turn, finish) = ScriptedTurn::gated(text_turn("actual final reply"));
    let provider = MockProvider::start(vec![turn]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (tx, rx) = std::sync::mpsc::channel();
    let app = crate::with_commands(
        mock_builder().channel_interceptor(move |view, id, _, body| {
            let InvokeResponseBody::Json(raw) = body else {
                panic!("expected JSON")
            };
            tx.send((view.label().to_string(), id.0, raw.to_owned()))
                .unwrap();
            true
        }),
    )
    .build(mock_context_with_updater_plugin())
    .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let sink = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink.clone()).await;
    app.manage(runtime.clone());
    let session = runtime.new_session().await.unwrap().session;
    let id = session.id;
    invoke_ipc(&main,"open_chat_window",json!({
        "sessionId":id,"workspacePath":workspace_key(&fixture.workspace),"createdAt":session.created_at,
    })).unwrap();
    let child = app
        .webview_windows()
        .into_values()
        .find(|w| chat_window::is_label(w.label()))
        .unwrap();
    let read = || invoke_ipc(&child, "read_chat_window", json!({})).unwrap();
    let subscribe = |id| {
        invoke_ipc(
            &child,
            "subscribe_chat_window",
            json!({"updates":format!("__CHANNEL__:{id}")}),
        )
        .unwrap()
    };
    let receive = || rx.recv_timeout(EVENT_TIMEOUT).unwrap();
    assert!(subscribe(23)["messages"].as_array().unwrap().is_empty());
    subscribe(24);
    let msg = Uuid::new_v4();
    let delta = |owner, text: &str| {
        sink.emit(&AgentEvent::TextDelta {
            session_id: owner,
            message_id: msg,
            delta: text.into(),
        })
    };
    delta(Uuid::new_v4(), "wrong owner");
    assert!(rx.try_recv().is_err());
    runtime.send_prompt("test chat window").await.unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    assert_eq!(receive(), (child.label().to_owned(), 24, "null".to_owned()));
    assert_eq!(read()["busy"], true);
    delta(id, "live ");
    delta(id, "reply");
    delta(Uuid::new_v4(), "wrong owner");
    assert_eq!(receive(), (child.label().to_owned(), 24, "null".to_owned()));
    assert!(rx.try_recv().is_err());
    let view = read();
    assert_eq!(
        view["messages"].as_array().unwrap().last().unwrap()["text"],
        "live reply"
    );
    assert!(!view.to_string().contains("wrong owner"));
    let other = runtime.new_session().await.unwrap().session;
    finish.send(()).unwrap();
    tokio::time::timeout(EVENT_TIMEOUT, async {
        while !runtime.running_turns_debug().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let view = read();
    assert_eq!(view["busy"], false);
    assert!(!view.to_string().contains("live reply"));
    assert!(view.to_string().contains("actual final reply"));
    assert_eq!(
        runtime.bootstrap().await.unwrap().session.unwrap().id,
        other.id
    );
    chat_window::disconnect(app.handle());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reopen_window_targets_only_the_reviewed_chat_without_switching_workspaces() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let runtime = AppRuntime::start(
        fixture.options(),
        Arc::new(TauriEventSink::new(app.handle().clone())),
    )
    .await;
    app.manage(runtime.clone());
    let live = runtime.new_session().await.unwrap().session;
    let project = workspace_key(&fixture.add_workspace("Recently closed"));
    let db =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    app.listen("chat-window-reopened", move |event| {
        let _ = tx.send(event.payload().to_owned());
    });
    let notice = || {
        serde_json::from_str::<serde_json::Value>(&rx.recv_timeout(EVENT_TIMEOUT).unwrap()).unwrap()
    };
    let older = create_history_session(&fixture, &project, "Older");
    let newer = create_history_session(&fixture, &project, "Newer");
    let remember = |id| {
        db.remember_chat_window(
            id,
            &project,
            db.get_session(id).unwrap().unwrap().created_at,
            Some("{malformed"),
        )
        .unwrap()
        .unwrap()
    };
    let undo = |receipt| invoke_ipc(&main, "reopen_chat_window", json!({"receipt":receipt}));
    let latest = || invoke_ipc(&main, "reopen_chat_window", json!({}));
    assert_eq!(latest().unwrap_err(), "No recent chat windows to reopen.");
    let stale = remember(older);
    let first = remember(older);
    let second = remember(newer);
    assert!(undo(stale).is_err());
    assert_eq!(app.webview_windows().len(), 1);
    assert!(rx.try_recv().is_err());
    undo(first).unwrap();
    assert_eq!(notice(), json!({"receipt":first}));
    assert_eq!(app.webview_windows().len(), 2);
    let child = app
        .webview_windows()
        .into_values()
        .find(|w| chat_window::is_label(w.label()))
        .unwrap();
    assert_eq!(
        invoke_ipc(&child, "read_chat_window", json!({})).unwrap()["session_id"],
        older.to_string()
    );
    assert_eq!(
        invoke_ipc(&child, "reopen_chat_window", json!({"receipt":second})).unwrap_err(),
        "This command is unavailable from this window."
    );
    assert!(undo(first).is_err());
    assert_eq!(db.recent_chat_windows().unwrap().len(), 1);
    latest().unwrap();
    assert_eq!(notice(), json!({"receipt":second}));
    assert_eq!(app.webview_windows().len(), 3);
    assert!(undo(second).is_err());
    assert!(db.recent_chat_windows().unwrap().is_empty());
    let manual = db
        .remember_chat_window(
            live.id,
            &workspace_key(&fixture.workspace),
            live.created_at,
            None,
        )
        .unwrap()
        .unwrap();
    invoke_ipc(&main,"open_chat_window",json!({"sessionId":live.id,"workspacePath":workspace_key(&fixture.workspace),"createdAt":live.created_at})).unwrap();
    assert_eq!(notice(), json!({"receipt":manual}));
    assert!(undo(manual).is_err());
    assert!(rx.try_recv().is_err());
    let snapshot = runtime.bootstrap().await.unwrap();
    assert_eq!(snapshot.workspace_path, workspace_key(&fixture.workspace));
    assert_eq!(snapshot.session.unwrap().id, live.id);
    chat_window::disconnect(app.handle());
    assert!(db.recent_chat_windows().unwrap().is_empty());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}
