use super::*;
use crate::app::markdown_export::save;
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};

fn transcript(
    fixture: &WorkspaceFixture,
    workspace: &str,
    text: &str,
) -> (SqliteRepository, SessionRecord) {
    let db = SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .unwrap();
    let row = db
        .create_session(&NewSession::new(workspace, "model").with_title("Never a filename"))
        .unwrap();
    db.append_message(&Message::text(row.id, Role::User, text, 1))
        .unwrap();
    (db, row)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn markdown_export_saves_explicit_inactive_row_as_inert_complete_text() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let workspace = runtime.bootstrap().await.unwrap().workspace_path;
    let (db, row) = transcript(&fixture, &workspace, "Hello λ");
    let active = runtime.new_session().await.unwrap();
    assert_ne!(active.session.id, row.id);
    db.append_message(&Message::text(
        active.session.id,
        Role::User,
        "other chat",
        2,
    ))
    .unwrap();
    db.append_message(&Message::text(
        row.id,
        Role::User,
        "<background-result>private",
        3,
    ))
    .unwrap();
    db.append_message(&Message::new(
        row.id,
        Role::Assistant,
        vec![
            MessagePart::reasoning("private", Some("private".into())),
            MessagePart::text("![exfil](https://example.com)\r\n\u{202e}<script>"),
            MessagePart::document("application/pdf", "private", Some("private".into())),
            MessagePart::image("image/png", "private", None),
            MessagePart::tool_call("x", "read", json!({"private":"field"})),
            MessagePart::text("## fake heading"),
        ],
        4,
    ))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("conversation.md");
    let choose = || {
        let path = out.clone();
        move || Ok(Some(path))
    };
    let result = save(
        &runtime,
        row.id,
        workspace.clone(),
        row.created_at,
        choose(),
    )
    .await
    .unwrap();
    assert_eq!(result.as_deref(), out.to_str());
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(text, "# TruongCode transcript\n\n## You\n\n    Hello λ\n\n## Assistant\n\n    ![exfil](https://example.com)\n    <script>\n    ## fake heading\n");
    assert!(save(
        &runtime,
        row.id,
        workspace.clone(),
        row.created_at,
        choose()
    )
    .await
    .is_err());
    assert_eq!(std::fs::read_to_string(&out).unwrap(), text);
    assert_eq!(
        save(&runtime, row.id, workspace, row.created_at, || Ok(None))
            .await
            .unwrap(),
        None
    );
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn markdown_export_revalidates_credentials_contents_and_owners_after_picker() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let workspace = runtime.bootstrap().await.unwrap().workspace_path;
    let temp = tempfile::tempdir().unwrap();
    let (_, row) = transcript(&fixture, &workspace, "ok");
    for (project, stamp) in [
        ("/other".to_string(), row.created_at),
        (workspace.clone(), row.created_at + 1),
    ] {
        assert!(save(&runtime, row.id, project, stamp, || panic!(
            "stale owner reached picker"
        ))
        .await
        .unwrap_err()
        .contains("changed"));
    }
    for text in ["desktop-test-key", "data:image/png;base64,QQ=="] {
        let (_, sensitive) = transcript(&fixture, &workspace, text);
        let error = save(
            &runtime,
            sensitive.id,
            workspace.clone(),
            sensitive.created_at,
            || panic!("sensitive content reached picker"),
        )
        .await
        .unwrap_err();
        assert!(error.contains("credential") && !error.contains(text));
    }
    for change in ["append", "move", "delete", "rotate"] {
        let (db, row) = transcript(&fixture, &workspace, "pending-key-12345");
        let store = fixture.paths.auth_store();
        let path = temp.path().join(format!("{change}.md"));
        let error = save(
            &runtime,
            row.id,
            workspace.clone(),
            row.created_at,
            move || {
                match change {
                    "append" => {
                        db.append_message(&Message::text(row.id, Role::Assistant, "new reply", 2))
                            .unwrap();
                    }
                    "move" => {
                        db.move_session_to_workspace(row.id, "/other").unwrap();
                    }
                    "delete" => assert!(db.delete_session(row.id).unwrap()),
                    "rotate" => store
                        .save_api_key("anthropic", "pending-key-12345")
                        .unwrap(),
                    _ => unreachable!(),
                }
                Ok(Some(path))
            },
        )
        .await
        .unwrap_err();
        assert!(
            error.contains(if change == "rotate" {
                "credential"
            } else {
                "changed"
            }),
            "{change}: {error}"
        );
    }
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn markdown_export_rejects_devices_other_extensions_streams_and_links() {
    let temp = tempfile::tempdir().unwrap();
    let write = |path: &Path| crate::artifacts::write_transcript(path, "hello");
    assert!(write(Path::new("relative.md")).is_err());
    for name in [
        "con.md",
        "COM¹.foo.md",
        "PRN .md",
        "file:ads.md",
        "script.bat",
        "a.md.txt",
        "raw",
        "x\n.md",
    ] {
        assert!(write(&temp.path().join(name)).is_err(), "{name}");
    }
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
    #[cfg(unix)]
    {
        let target = temp.path().join("new.md");
        let link = temp.path().join("shortcut.md");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(write(&link).is_err());
        assert!(!target.exists());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn markdown_export_ipc_requires_original_workspace_and_creation_time() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let row = runtime.new_session().await.unwrap().session;
    let workspace = runtime.bootstrap().await.unwrap().workspace_path;
    let bad = invoke_ipc(
        &webview,
        "save_session_markdown",
        json!({
            "sessionId":row.id, "workspace":workspace, "createdAt":row.created_at+1
        }),
    )
    .unwrap_err();
    assert!(bad.to_string().contains("changed"), "{bad}");
    assert!(invoke_ipc(
        &webview,
        "save_session_markdown",
        json!({"sessionId":row.id, "workspace":workspace})
    )
    .is_err());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn markdown_export_keeps_recording_turns_in_order_without_metadata() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let workspace = runtime.bootstrap().await.unwrap().workspace_path;
    let (db, row) = transcript(&fixture, &workspace, "First");
    let audio = MessagePart::recording("audio/wav", "private", Some("private.wav".into()));
    db.append_message(&Message::new(
        row.id,
        Role::User,
        vec![audio.clone(), audio.clone()],
        2,
    ))
    .unwrap();
    db.append_message(&Message::text(row.id, Role::Assistant, "Answer", 3))
        .unwrap();
    db.append_message(&Message::new(
        row.id,
        Role::User,
        vec![audio, MessagePart::text("Follow up")],
        4,
    ))
    .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("conversation.md");
    let out = path.clone();
    save(&runtime, row.id, workspace, row.created_at, move || {
        Ok(Some(out))
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(),
        "# TruongCode transcript\n\n## You\n\n    First\n\n## You\n\n    [Attachment omitted]\n\n## Assistant\n\n    Answer\n\n## You\n\n    Follow up\n");
    runtime.shutdown().await;
    provider.shutdown().await;
}
