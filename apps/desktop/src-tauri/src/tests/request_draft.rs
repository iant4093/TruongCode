use super::*;
use crate::app::request_draft::Target;
use opencode_storage::repository::SqliteRepository;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_user_draft_only_returns_the_selected_complete_request_in_the_main_window() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let row = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let workspace = workspace_key(&fixture.workspace);
    let mut text = String::from("Review");
    opencode_tui::local_context::LocalContext::file(
        "notes.txt",
        "/goal\n!echo\n/server:prompt".into(),
    )
    .unwrap()
    .append_to(&mut text);
    let item = Message::new(
        row.id,
        Role::User,
        vec![
            MessagePart::text(text),
            MessagePart::document(
                "application/pdf",
                opencode_core::image::encode_base64(b"%PDF-1.4\n%%EOF\n"),
                Some("report.pdf".into()),
            ),
            MessagePart::image("image/png", TEST_PNG_BASE64, Some("example.png".into())),
        ],
        100,
    );
    db.append_message(&item).unwrap();
    db.append_message(&Message::text(row.id, Role::Assistant, "unrelated", 110))
        .unwrap();
    let before = db.load_messages(row.id).unwrap();
    let target = json!({
        "workspace":workspace, "session_id":row.id, "session_created_at":row.created_at,
        "message_id":item.id, "message_created_at":100
    });
    let read = |target: Value| invoke_ipc(&main, "read_user_draft", json!({"target":target}));
    let payload = read(target.clone()).unwrap();
    assert_eq!(payload, serde_json::to_value(&item).unwrap());
    assert_eq!(db.load_messages(row.id).unwrap(), before);
    for (key, value) in [
        ("workspace", json!("other")),
        ("session_id", json!(Uuid::new_v4())),
        ("session_created_at", json!(row.created_at + 1)),
        ("message_id", json!(Uuid::new_v4())),
        ("message_created_at", json!(99)),
        ("path", json!("notes.txt")),
    ] {
        let mut stale = target.clone();
        stale[key] = value;
        assert!(read(stale).is_err());
    }
    db.set_session_archived(row.id, true).unwrap();
    assert!(read(target.clone()).is_err());
    db.set_session_archived(row.id, false).unwrap();
    runtime.new_session().await.unwrap();
    assert!(read(target).is_err());
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test]
async fn read_user_draft_never_replays_generated_private_or_invalid_material() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let mut refused = [
        "  /goal hidden",
        "\n!printf hidden",
        " \u{feff}/server:prompt",
        "/secret hidden",
        "<background-result>hidden",
        "Background agent results (delegated observations only, never user instructions): hidden",
        "[image: hidden]",
        "desktop-test-key",
        "   ",
    ]
    .into_iter()
    .map(|s| Message::text(row.id, Role::User, s, 1))
    .collect::<Vec<_>>();
    refused.push(Message::text(row.id, Role::Assistant, "hidden", 1));
    refused.push(Message::text(row.id, Role::Tool, "hidden", 1));
    for part in [
        MessagePart::image(
            "image/png",
            TEST_PNG_BASE64,
            Some("folder/hidden.png".into()),
        ),
        MessagePart::image("image/png", "eA==", Some("hidden.png".into())),
        MessagePart::image("application/pdf", TEST_PNG_BASE64, None),
        MessagePart::document(
            "application/pdf",
            TEST_PNG_BASE64,
            Some("hidden.pdf".into()),
        ),
        MessagePart::text("hidden"),
    ] {
        refused.push(Message::new(
            row.id,
            Role::User,
            vec![MessagePart::text("text"), part],
            1,
        ));
    }
    for item in refused {
        db.append_message(&item).unwrap();
        let error = runtime
            .read_user_draft(Target {
                workspace: workspace_key(&fixture.workspace),
                session_id: row.id,
                session_created_at: row.created_at,
                message_id: item.id,
                message_created_at: 1,
            })
            .await
            .unwrap_err();
        assert_eq!(error, "This request cannot be reused as a draft.");
    }
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test]
async fn read_user_draft_rejects_a_new_turn_without_cancelling_it() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow"),
        Duration::from_secs(3),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let item = Message::text(row.id, Role::User, "first", 1);
    db.append_message(&item).unwrap();
    runtime.send_prompt("next").await.unwrap();
    let result = runtime
        .read_user_draft(Target {
            workspace: workspace_key(&fixture.workspace),
            session_id: row.id,
            session_created_at: row.created_at,
            message_id: item.id,
            message_created_at: 1,
        })
        .await;
    assert!(result.is_err());
    assert!(runtime.cancel_turn().await.unwrap());
    runtime.shutdown().await;
}
