use super::*;
use crate::{chat_window, settings_window};
use tauri::ipc::InvokeResponseBody;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_link_approval_requires_the_same_live_chat_and_a_restricted_destination() {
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
    let manager = Arc::new(crate::browser::BrowserManager::detached());
    app.manage(manager.clone());
    let workspace = workspace_key(&fixture.workspace);
    let session = runtime.new_session().await.unwrap().session;
    let owner = json!({"sessionId":session.id,"createdAt":session.created_at,"parentId":null});
    let open = |project: &str, chat: &Value, url: &str| {
        invoke_ipc(
            &main,
            "browser_open_preview_link",
            json!({"workspace":project,"chat":chat,"url":url}),
        )
        .expect_err("a detached manager cannot create a webview")
    };
    let docs = "https://docs.example.com/reference";
    let detached = json!(crate::browser::NO_WINDOW_ERROR);
    for target in [
        "https://localhost/",
        "https://secret@docs.example.com/",
        "https://docs.example.com/?key=private",
        "file:///etc/notes",
        "about:blank",
    ] {
        let reason = open(&workspace, &owner, target);
        assert_eq!(
            reason,
            json!("This preview link cannot open in the browser.")
        );
    }
    assert_ne!(open("stale", &owner, docs), detached);
    assert_ne!(open(&workspace, &Value::Null, docs), detached);
    let replaced = json!({"sessionId":session.id,"createdAt":session.created_at+1});
    assert_ne!(open(&workspace, &replaced, docs), detached);
    assert_eq!(open(&workspace, &owner, docs), detached);
    runtime.new_session().await.unwrap();
    assert_ne!(open(&workspace, &owner, docs), detached);
    assert!(manager.state().tabs.is_empty());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_chat_window_preserves_the_displayed_owner_and_protects_its_private_empty_draft() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let runtime = AppRuntime::start(
        fixture.options().with_mode(AgentMode::Plan),
        Arc::new(TauriEventSink::new(app.handle().clone())),
    )
    .await;
    app.manage(runtime.clone());
    let db =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let first = runtime.new_session().await.unwrap().session;
    assert_eq!(first.mode, AgentMode::Plan);
    let workspace = workspace_key(&fixture.workspace);
    let source = json!({"kind":"chat","workspace":workspace,"sessionId":first.id,"createdAt":first.created_at});
    let draft = json!({"kind":"draft","workspace":workspace});
    let open = |target: &Value, mode: &str| {
        invoke_ipc(
            &main,
            "new_chat_window",
            json!({"source":target,"mode":mode}),
        )
    };
    let count = || db.list_sessions().unwrap().len();
    let initial = count();
    for (key, value) in [
        ("createdAt", json!(first.created_at + 1)),
        ("workspace", json!("/foreign")),
        ("sessionId", json!(Uuid::new_v4())),
        ("parentId", json!(first.id)),
    ] {
        let mut invalid = source.clone();
        invalid[key] = value;
        assert!(open(&invalid, "plan").is_err());
    }
    assert!(open(&draft, "plan").is_err());
    assert!(open(&source, "build").is_err());
    assert_eq!(count(), initial);
    assert_eq!(app.webview_windows().len(), 1);

    let receipt = open(&source, "plan").unwrap();
    let id = Uuid::parse_str(receipt["id"].as_str().unwrap()).unwrap();
    assert_ne!(id, first.id);
    assert_eq!(count(), initial + 1);
    assert_eq!(receipt["mode"], "plan");
    assert_eq!(receipt["model_id"], first.model_id);
    assert!(receipt["parent_id"].is_null());
    let child = app
        .webview_windows()
        .into_values()
        .find(|w| chat_window::is_label(w.label()))
        .unwrap();
    assert!(invoke_ipc(
        &child,
        "new_chat_window",
        json!({"source":source,"mode":"plan"})
    )
    .is_err());
    let read = || invoke_ipc(&child, "read_chat_window", json!({})).unwrap();
    let view = read();
    assert_eq!(view["session_id"], id.to_string());
    assert_eq!(view["created_at"], receipt["created_at"]);
    assert_eq!(view["mode"], "plan");
    assert_eq!(view["messages"], json!([]));
    assert!(view["send_token"].is_string());
    assert!(db.load_messages(id).unwrap().is_empty());
    assert_eq!(
        runtime.bootstrap().await.unwrap().session.unwrap().id,
        first.id
    );

    let empty = db
        .create_session(&opencode_storage::repository::NewSession::new(
            workspace.clone(),
            first.model_id.clone(),
        ))
        .unwrap();
    let keep = json!({"keepIds":[],"expectedWorkspace":workspace});
    let removed = invoke_ipc(&main, "prune_empty_sessions", keep).unwrap();
    assert_eq!(removed, json!([empty.id]));
    assert_eq!(read()["session_id"], id.to_string());
    assert_eq!(count(), initial + 1);
    let display = runtime.begin_new_thread().await.unwrap();
    assert!(display.session.is_none());
    assert!(open(&source, "plan").is_err());
    let second = open(&draft, "plan").unwrap();
    assert_ne!(second["id"], receipt["id"]);
    assert_eq!(second["mode"], "plan");
    assert_eq!(count(), initial + 2);
    assert!(runtime.bootstrap().await.unwrap().session.is_none());
    assert_eq!(app.webview_windows().len(), 3);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fresh_window_capacity_check_precedes_session_creation_and_keeps_active_turns() {
    let (turn, finish) = ScriptedTurn::gated(text_turn("stayed on the first chat"));
    let provider = MockProvider::start(vec![turn]).await;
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
    let db =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let first = runtime.new_session().await.unwrap().session;
    runtime.send_prompt("private work").await.unwrap();
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let source = json!({"kind":"chat","workspace":workspace_key(&fixture.workspace),
        "sessionId":first.id,"createdAt":first.created_at});
    let open = || {
        invoke_ipc(
            &main,
            "new_chat_window",
            json!({"source":source,"mode":first.mode}),
        )
    };
    let initial = db.list_sessions().unwrap().len();
    let mut created = std::collections::BTreeSet::new();
    for _ in 0..10 {
        let row = open().unwrap();
        assert!(created.insert(row["id"].as_str().unwrap().to_owned()));
    }
    assert!(open()
        .unwrap_err()
        .to_string()
        .contains("Close a chat window"));
    assert_eq!(app.webview_windows().len(), 11);
    assert_eq!(db.list_sessions().unwrap().len(), initial + 10);
    let active = runtime.bootstrap().await.unwrap();
    assert_eq!(active.session.unwrap().id, first.id);
    assert_eq!(active.running_session_ids, vec![first.id.to_string()]);
    assert_eq!(provider.request_count(), 1);
    finish.send(()).unwrap();
    runtime.shutdown().await;
    provider.shutdown().await;
}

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
        "open_mcp_app_chat",
        "inspect_mcp_app_request",
        "resolve_mcp_app_request",
        "send_prompt",
        "reply_permission",
        "prepare_session_delete",
        "read_user_draft",
        "read_chat_recording",
        "discard_session_delete",
        "delete_session",
        "open_chat_window",
        "terminal_open",
        "browser_open_terminal_link",
        "browser_open_preview_link",
        "terminal_attach",
        "open_in_terminal",
        "list_mcp_prompts",
        "list_session_jobs",
        "read_session_job",
        "stop_session_job",
        "prepare_model_setup",
        "complete_model_setup",
        "cancel_model_setup",
        "preview_provider_models",
        "add_provider_model",
        "cancel_provider_models",
        "begin_dictation",
        "end_dictation",
        "get_settings_overview",
        "set_local_feature",
        "set_openai_decisions",
        "set_openai_decisions_here",
        "set_google_decisions",
        "set_compatible_skills",
        "set_compaction",
        "subscribe_settings_window",
        "workspace_file_definitions",
        "workspace_file_locations",
        "open_workspace_definition",
        "cancel_workspace_file_symbols",
        "read_image_attachment",
        "worktree_create",
        "remote_start",
        "remote_set_screen_active",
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
    let old = subscribe(23);
    assert!(old["messages"].as_array().unwrap().is_empty());
    let new = subscribe(24);
    assert_ne!(new["send_token"], old["send_token"]);
    assert!(invoke_ipc(
        &child,
        "chat_window_prompt",
        json!({"token":old["send_token"],"text":"stale subscription"})
    )
    .is_err());
    assert_eq!(read()["send_token"], new["send_token"]);
    chat_window::request_close(&child);
    let (label, channel, raw) = receive();
    assert_eq!((label.as_str(), channel), (child.label(), 24));
    let ticket = serde_json::from_str::<Uuid>(&raw).unwrap();
    assert!(invoke_ipc(
        &child,
        "chat_window_prompt",
        json!({
            "token":new["send_token"], "text":"raced the close request"
        })
    )
    .is_err());
    invoke_ipc(
        &child,
        "chat_window_control",
        json!({
            "control":{"request":ticket,"choice":"keep"}
        }),
    )
    .unwrap();
    assert_eq!(read()["send_token"], new["send_token"]);
    assert_eq!(provider.request_count(), 0);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn window_prompt_uses_a_single_bound_receipt_and_keeps_the_workbench_selection() {
    let (turn, finish) = ScriptedTurn::gated(text_turn("answer from secondary"));
    let provider = MockProvider::start(vec![turn]).await;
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
    let (tx, rx) = std::sync::mpsc::channel();
    app.listen(crate::AGENT_EVENT_NAME, move |event| {
        if let Ok(AgentEvent::ExternalPrompt {
            session_id,
            message_id,
            workspace_path,
            text,
        }) = serde_json::from_str(event.payload())
        {
            let _ = tx.send((session_id, message_id, workspace_path, text));
        }
    });
    let db =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let here = workspace_key(&fixture.workspace);
    let first = runtime.new_session().await.unwrap().session;
    let open = |id, at| {
        invoke_ipc(
            &main,
            "open_chat_window",
            json!({"sessionId":id,"workspacePath":here,"createdAt":at}),
        )
        .unwrap()
    };
    open(first.id, first.created_at);
    let child = app
        .webview_windows()
        .into_values()
        .find(|w| chat_window::is_label(w.label()))
        .unwrap();
    let read = || invoke_ipc(&child, "read_chat_window", json!({})).unwrap();
    let ticket = || Uuid::parse_str(read()["send_token"].as_str().unwrap()).unwrap();
    let send = |token, text: &str| {
        invoke_ipc(
            &child,
            "chat_window_prompt",
            json!({"token":token,"text":text}),
        )
    };
    let stale = ticket();
    assert_eq!(ticket(), stale);
    let second = runtime.new_session().await.unwrap().session;
    open(second.id, second.created_at);
    let other = app
        .webview_windows()
        .into_values()
        .find(|w| chat_window::is_label(w.label()) && w.label() != child.label())
        .unwrap();
    let body = json!({"token":stale,"text":"wrong window"});
    for window in [&main, &other] {
        assert!(invoke_ipc(window, "chat_window_prompt", body.clone()).is_err());
    }
    db.append_message(&Message::text(first.id, Role::User, "original question", 2))
        .unwrap();
    assert!(send(stale, "stale").is_err());
    assert_eq!(provider.request_count(), 0);
    let current = ticket();
    assert_ne!(current, stale);
    assert!(send(stale, "stale again").is_err());
    assert!(invoke_ipc(
        &child,
        "chat_window_prompt",
        json!({"token":current,"sessionId":second.id,"text":"misdirected"})
    )
    .is_err());
    for text in [
        "",
        "  \n\t",
        "bad\0text",
        "/connect Should-not-be-logged",
        "  /SeCReT=x",
        "\u{feff}/secret abc",
        &"🦀".repeat(16 * 1024 + 1),
    ] {
        let error = send(current, text).unwrap_err();
        assert_eq!(error, chat_window::UNAVAILABLE);
    }
    assert_eq!(ticket(), current);
    assert_eq!(provider.request_count(), 0);
    let prompt = "  /help literal question 🧪\nnext line  ";
    send(current, prompt).unwrap();
    let saved = db.load_messages(first.id).unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(saved[1].role, Role::User);
    assert_eq!(
        saved[1].parts,
        vec![opencode_core::MessagePart::text(prompt)]
    );
    assert_eq!(
        rx.recv_timeout(EVENT_TIMEOUT).unwrap(),
        (first.id, saved[1].id, here, prompt.to_owned())
    );
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    let busy = read();
    assert_eq!(busy["busy"], true);
    assert!(busy["send_token"].is_null());
    assert!(send(current, "duplicate-fixture-should-never-arrive").is_err());
    let displayed = runtime.bootstrap().await.unwrap();
    assert_eq!(displayed.session.unwrap().id, second.id);
    assert!(displayed.messages.is_empty());
    assert_eq!(displayed.running_session_ids, vec![first.id.to_string()]);
    assert_eq!(provider.request_count(), 1);
    finish.send(()).unwrap();
    tokio::time::timeout(EVENT_TIMEOUT, async {
        while !runtime.running_turns_debug().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(read().to_string().contains("answer from secondary"));
    let latest = ticket();
    assert_ne!(current, latest);
    assert!(send(current, "duplicate-fixture-should-never-arrive").is_err());
    assert!(db.load_messages(second.id).unwrap().is_empty());
    assert!(rx.try_recv().is_err());
    // The mock also receives a detached title call after a successful reply.
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;
    assert_eq!(provider.request_count(), 2);
    assert_eq!(title_requests(&provider).len(), 1);
    let turns = non_title_requests(&provider);
    assert_eq!(turns.len(), 1);
    assert!(turns[0].contains("literal question"));
    assert!(!turns[0].contains("duplicate-fixture-should-never-arrive"));
    chat_window::disconnect(app.handle());
    assert!(send(latest, "closed").is_err());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn chat_window_never_falls_back_to_new_models_sensitive_text_or_changed_directories() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let definition = |model| {
        write_custom_agent(
            &fixture,
            "critic",
            &format!("---\ndescription: Review\nmode: primary\nmodel: {model}\n---\nReview.\n"),
        )
    };
    definition(CHEAP_MODEL);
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
    let first = runtime.new_session().await.unwrap().session;
    let here = workspace_key(&fixture.workspace);
    assert_eq!(
        runtime.set_agent("critic").await.unwrap().model_id,
        CHEAP_MODEL
    );
    invoke_ipc(
        &main,
        "open_chat_window",
        json!({"sessionId":first.id,"workspacePath":here,"createdAt":first.created_at}),
    )
    .unwrap();
    let child = app
        .webview_windows()
        .into_values()
        .find(|w| chat_window::is_label(w.label()))
        .unwrap();
    let read = || invoke_ipc(&child, "read_chat_window", json!({})).unwrap();
    let ticket = || {
        let view = read();
        assert_eq!(view["agent"], "critic");
        assert_eq!(view["model_id"], CHEAP_MODEL);
        Uuid::parse_str(view["send_token"].as_str().unwrap()).unwrap()
    };
    let denied = |token, text: &str| {
        assert_eq!(
            invoke_ipc(
                &child,
                "chat_window_prompt",
                json!({"token":token,"text":text})
            )
            .unwrap_err(),
            chat_window::UNAVAILABLE
        )
    };
    denied(ticket(), "please repeat desktop-test-key");
    let old = ticket();
    definition(TEST_MODEL);
    denied(old, "stale agent definition");
    let db =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert_eq!(
        db.get_session_agent(first.id).unwrap().as_deref(),
        Some("critic")
    );
    assert!(runtime.running_turns_debug().await.is_empty());
    definition(CHEAP_MODEL);
    let initial = ticket();
    std::fs::create_dir(fixture.workspace.join("ui")).unwrap();
    let change = {
        let host = runtime.clone();
        let project = here.clone();
        tokio::spawn(async move {
            host.change_session_directory(&first.id.to_string(), &project, Some("ui".into()))
                .await
        })
    };
    let request = wait_for_pending_permission(&runtime).await;
    assert_eq!(request.session_id, first.id);
    assert_eq!(request.action, PermissionAction::Read);
    assert!(request.target.ends_with("/ui"));
    assert_eq!(
        invoke_ipc(
            &child,
            "reply_permission",
            json!({"requestId":request.id,"decision":"allow"})
        )
        .unwrap_err(),
        "This command is unavailable from this window."
    );
    assert_eq!(runtime.pending_permissions().await.len(), 1);
    assert!(runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .unwrap());
    change.await.unwrap().unwrap();
    assert_eq!(
        db.session_directory(first.id, &here).unwrap().as_deref(),
        Some("ui")
    );
    denied(initial, "wrong working directory");
    let current = ticket();
    runtime
        .set_session_archived(&first.id.to_string(), true)
        .await
        .unwrap();
    runtime
        .set_session_archived(&first.id.to_string(), false)
        .await
        .unwrap();
    denied(current, "archived and restored");
    assert!(db.load_messages(first.id).unwrap().is_empty());
    assert_eq!(provider.request_count(), 0);
    chat_window::disconnect(app.handle());
    runtime.shutdown().await;
    provider.shutdown().await;
}
