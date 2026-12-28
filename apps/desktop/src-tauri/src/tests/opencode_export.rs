use super::*;
use crate::app::opencode_export::save;
use opencode_storage::repository::SqliteRepository;
use opencode_tui::cli::transfer::parse_opencode_text;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_save_only_writes_inert_text_and_fresh_redacted_copies() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let row = app.new_session().await.unwrap().session;
    let workspace = workspace_key(&fixture.workspace);
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.append_message(&Message::text(row.id, Role::User, "Hello 世界", 1))
        .unwrap();
    db.append_message(&Message::text(
        row.id,
        Role::User,
        "<background-result>private-job",
        2,
    ))
    .unwrap();
    db.append_message(&Message::new(
        row.id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("private-reasoning", None),
            MessagePart::text("use"),
            MessagePart::text("ful"),
            MessagePart::image("image/png", "private-data", None),
            MessagePart::tool_call("x", "read", json!({"name":"private-tool"})),
        ],
        3,
    ))
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let selected = root.join("copy");
    let destination = selected.with_extension("json");
    let path = save(
        &app,
        row.id,
        workspace.clone(),
        row.created_at,
        false,
        move || Ok(Some(selected)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(Path::new(&path), destination);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("private-"));
    assert!(!text.contains(&workspace));
    let parsed = parse_opencode_text(&text).unwrap();
    assert!(parsed.mode.is_none() && parsed.model_id.is_empty());
    assert_eq!(parsed.messages.len(), 2);
    assert_eq!(
        parsed.messages[0].parts,
        vec![MessagePart::text("Hello 世界")]
    );
    assert_eq!(parsed.messages[1].parts, vec![MessagePart::text("useful")]);
    assert!(save(
        &app,
        row.id,
        workspace.clone(),
        row.created_at,
        true,
        move || Ok(Some(destination))
    )
    .await
    .is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);

    db.append_message(&Message::new(
        row.id,
        Role::User,
        vec![MessagePart::recording(
            "audio/wav",
            "private-invalid",
            Some("private-recording.wav".into()),
        )],
        4,
    ))
    .unwrap();
    assert!(save(
        &app,
        row.id,
        workspace.clone(),
        row.created_at,
        false,
        || panic!("recording reached chooser")
    )
    .await
    .unwrap_err()
    .contains("recordings"));
    let mut copies = Vec::new();
    for name in ["redacted.json", "second.JSON"] {
        let choice = root.join(name);
        let path = save(
            &app,
            row.id,
            workspace.clone(),
            row.created_at,
            true,
            move || Ok(Some(choice)),
        )
        .await
        .unwrap()
        .unwrap();
        let body = std::fs::read_to_string(path).unwrap();
        for private in [
            "Hello",
            "useful",
            "private-",
            &workspace,
            &row.id.simple().to_string(),
        ] {
            assert!(!body.contains(private));
        }
        assert!(body.contains("[redacted: recording]"));
        assert_eq!(parse_opencode_text(&body).unwrap().messages.len(), 4);
        copies.push(serde_json::from_str::<serde_json::Value>(&body).unwrap());
    }
    assert_ne!(copies[0]["info"]["id"], copies[1]["info"]["id"]);
    assert_ne!(
        copies[0]["messages"][0]["id"],
        copies[1]["messages"][0]["id"]
    );
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_save_rechecks_rows_window_and_credentials_and_never_overwrites() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let workspace = workspace_key(&fixture.workspace);
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let row = app.new_session().await.unwrap().session;
    db.append_message(&Message::text(row.id, Role::User, "Plain text", 1))
        .unwrap();
    for (project, stamp) in [
        (workspace.clone(), row.created_at + 1),
        ("other".to_owned(), row.created_at),
    ] {
        assert!(save(&app, row.id, project, stamp, false, || panic!(
            "stale owner"
        ))
        .await
        .unwrap_err()
        .contains("changed"));
    }
    assert_eq!(
        save(
            &app,
            row.id,
            workspace.clone(),
            row.created_at,
            false,
            || Ok(None)
        )
        .await
        .unwrap(),
        None
    );
    let attempted = root.join("wrong.md");
    assert!(save(
        &app,
        row.id,
        workspace.clone(),
        row.created_at,
        false,
        move || Ok(Some(attempted))
    )
    .await
    .unwrap_err()
    .contains(".json"));
    for (change, sanitize) in [
        ("window", false),
        ("append", true),
        ("append", false),
        ("recording", false),
        ("rotate", false),
    ] {
        let row = app.new_session().await.unwrap().session;
        db.append_message(&Message::text(row.id, Role::User, "pending-key-", 1))
            .unwrap();
        db.append_message(&Message::text(row.id, Role::Assistant, "  12345", 2))
            .unwrap();
        let next = db.clone();
        let owner = app.clone();
        let store = fixture.paths.auth_store();
        let dest = root.join("pending.json");
        let error = save(
            &app,
            row.id,
            workspace.clone(),
            row.created_at,
            sanitize,
            move || {
                match change {
                    "window" => owner.disconnect_reviews(false),
                    "append" => {
                        next.append_message(&Message::text(row.id, Role::Assistant, "later", 3))
                            .unwrap();
                    }
                    "recording" => {
                        next.append_message(&Message::new(
                            row.id,
                            Role::User,
                            vec![MessagePart::recording("audio/wav", "private", None)],
                            3,
                        ))
                        .unwrap();
                    }
                    "rotate" => {
                        store
                            .save_api_key("anthropic", "pending-key-12345")
                            .unwrap();
                    }
                    _ => unreachable!(),
                }
                Ok(Some(dest))
            },
        )
        .await
        .unwrap_err();
        let reason = match change {
            "rotate" => "credential",
            "recording" => "recording",
            _ => "changed",
        };
        assert!(
            error.contains(reason) && !error.contains("pending-key"),
            "{error}"
        );
        if change == "rotate" {
            assert!(save(
                &app,
                row.id,
                workspace.clone(),
                row.created_at,
                false,
                || panic!("credential reached chooser")
            )
            .await
            .unwrap_err()
            .contains("credential"));
            assert_eq!(
                save(
                    &app,
                    row.id,
                    workspace.clone(),
                    row.created_at,
                    true,
                    || Ok(None)
                )
                .await
                .unwrap(),
                None
            );
        }
    }
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_save_ipc_needs_main_window_exact_owner_and_explicit_format() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let row = runtime.new_session().await.unwrap().session;
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    app.manage(runtime.clone());
    let window = |label: &str| {
        WebviewWindowBuilder::new(&app, label, Default::default())
            .build()
            .unwrap()
    };
    let main = window("main");
    let settings = window("settings");
    let ipc = "save_opencode_session";
    let mut payload = json!({"sessionId":row.id,"workspace":workspace_key(&fixture.workspace),"createdAt":row.created_at+1,"sanitize":true});
    assert_eq!(
        invoke_ipc(&settings, ipc, payload.clone()).unwrap_err(),
        "This command is unavailable from this window."
    );
    assert!(invoke_ipc(&main, ipc, payload.clone())
        .unwrap_err()
        .to_string()
        .contains("changed"));
    payload.as_object_mut().unwrap().remove("sanitize");
    assert!(invoke_ipc(&main, ipc, payload)
        .unwrap_err()
        .to_string()
        .contains("sanitize"));
    runtime.shutdown().await;
    provider.shutdown().await;
}
