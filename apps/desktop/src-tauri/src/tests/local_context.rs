use super::*;
use crate::attachments::{
    context::{validate_prompt, TOO_LARGE},
    validate_attachments, AttachmentInput, ERR_ATTACHMENTS_TOO_LARGE, ERR_TOO_MANY_ATTACHMENTS,
    MAX_ATTACHMENTS,
};
use opencode_tui::local_context::{LocalContext, DIRECTORY_TYPE, FILE_TYPE, MAX_CONTEXT_BYTES};
use tauri_plugin_dialog::FilePath;

fn input(kind: &str, name: &str, data: impl Into<String>) -> AttachmentInput {
    AttachmentInput {
        media_type: kind.to_owned(),
        name: Some(name.to_owned()),
        data: data.into(),
    }
}

#[test]
fn local_context_caps_count_and_bytes_across_types_and_never_impersonates_media() {
    let sample = input(FILE_TYPE, "n", "text");
    assert!(validate_attachments(std::slice::from_ref(&sample)).is_err());
    assert!(validate_prompt(None, vec![sample.clone()]).is_err());
    let mut too_many = vec![sample.clone(); MAX_ATTACHMENTS];
    too_many.push(input("image/png", "i", TEST_PNG_BASE64));
    assert_eq!(
        validate_prompt(Some(""), too_many).unwrap_err(),
        ERR_TOO_MANY_ATTACHMENTS
    );
    let max = input(FILE_TYPE, "unicode", "é".repeat(MAX_CONTEXT_BYTES / 2));
    assert_eq!(
        validate_prompt(Some(""), vec![sample, max]).unwrap_err(),
        TOO_LARGE
    );
    let media = |kind: &str, header: &[u8], mibs: usize| {
        let mut bytes = header.to_vec();
        bytes.resize(mibs * MAX_CONTEXT_BYTES, b'a');
        input(kind, "sample", opencode_core::image::encode_base64(&bytes))
    };
    let files = vec![
        media("application/pdf", b"%PDF-1.4", 16),
        input(DIRECTORY_TYPE, "abc", "file.rs"),
        media("image/png", TEST_PNG_BYTES, 4),
    ];
    assert_eq!(
        validate_prompt(Some("ok"), files).unwrap_err(),
        ERR_ATTACHMENTS_TOO_LARGE
    );
}

#[test]
fn local_context_rejects_forged_directory_paths_controls_and_binary_payloads_without_echoes() {
    for (kind, body) in [
        (DIRECTORY_TYPE, "../PRIVATE"),
        (DIRECTORY_TYPE, "PRIVATE/child"),
        (DIRECTORY_TYPE, "PRIVATE\nPRIVATE"),
        (DIRECTORY_TYPE, "b\nPRIVATE"),
        (DIRECTORY_TYPE, "PRIVATE\\key"),
        (DIRECTORY_TYPE, ".PRIVATE"),
        (FILE_TYPE, "PRIVATE\0file"),
        (FILE_TYPE, "PRIVATE\u{1b}c"),
        (FILE_TYPE, "%PDF-1.4\nPRIVATE"),
        (FILE_TYPE, "   "),
    ] {
        let error = validate_prompt(Some("ok"), vec![input(kind, "PRIVATE", body)]).unwrap_err();
        assert!(!error.contains("PRIVATE"));
    }
}

#[tokio::test]
async fn context_pick_cancel_rejects_uris_links_and_wrong_owners_before_reading() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    for (workspace, id) in [("wrong", None), (&key, Some(Uuid::new_v4()))] {
        assert!(app
            .pick_local_context_with(workspace, id, false, |_| panic!("stale picker opened"))
            .await
            .is_err());
    }
    assert!(app
        .pick_local_context_with(&key, None, false, |reply| reply(None))
        .await
        .unwrap()
        .is_none());
    let root = TempDir::new().unwrap();
    let file = root.path().join("PRIVATE");
    std::fs::write(&file, "body").unwrap();
    let mut rejected = vec![
        (
            FilePath::Url(tauri::Url::from_file_path(&file).unwrap()),
            false,
        ),
        (FilePath::Path(root.path().to_owned()), false),
        (FilePath::Path(file.clone()), true),
        (FilePath::Path("PRIVATE".into()), false),
    ];
    #[cfg(unix)]
    {
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        rejected.push((FilePath::Path(link), false));
    }
    rejected.push((FilePath::Path(root.path().join("missing")), false));
    for (picked, directory) in rejected {
        let error = app
            .pick_local_context_with(&key, None, directory, |send| send(Some(picked)))
            .await
            .err()
            .unwrap();
        assert!(!error.contains("PRIVATE"));
    }
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_pick_keeps_one_dialog_and_revokes_stale_aba_chat_draft_and_document() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let key = app.begin_new_thread().await.unwrap().workspace_path;
    let file = fixture.workspace.join("text.txt");
    std::fs::write(&file, "unseen").unwrap();
    let first = app.new_session().await.unwrap().session.id;
    for action in 0..4 {
        let id = if action == 0 { Some(first) } else { None };
        let (open, pending) = tokio::sync::oneshot::channel();
        let picker = app.clone();
        let workspace = key.clone();
        let task = tokio::spawn(async move {
            picker
                .pick_local_context_with(&workspace, id, false, move |reply| {
                    let _ = open.send(reply);
                })
                .await
        });
        let reply = pending.await.unwrap();
        let second = app
            .pick_local_context_with(&key, id, false, |_| panic!("opened two dialogs"))
            .await;
        assert!(second.err().unwrap().contains("already open"));
        match action {
            0 => {
                app.new_session().await.unwrap();
                app.load_session(&first.to_string()).await.unwrap();
            }
            1 => {
                app.begin_new_thread().await.unwrap();
            }
            2 => app.disconnect_reviews(false),
            _ => {
                task.abort();
                assert!(task.await.is_err());
                let duplicate = app
                    .pick_local_context_with(&key, id, false, |_| {
                        panic!("caller cancellation lost dialog")
                    })
                    .await;
                assert!(duplicate.err().unwrap().contains("already open"));
                reply(None);
                continue;
            }
        }
        reply(Some(FilePath::Path(file.clone())));
        let error = task.await.unwrap().err().unwrap();
        assert!(error.contains("active chat changed"));
        app.begin_new_thread().await.unwrap();
    }
    assert!(app
        .pick_local_context_with(&key, None, false, |reply| reply(None))
        .await
        .unwrap()
        .is_none());
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_context_review_freezes_user_selection_then_sends_and_persists_before_media() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("answer")),
        ScriptedTurn::new(text_turn("Title")),
        ScriptedTurn::new(text_turn("second")),
    ])
    .await;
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
    let key = runtime.begin_new_thread().await.unwrap().workspace_path;
    let picked = TempDir::new().unwrap();
    let root = picked.path().join("folder");
    std::fs::create_dir_all(root.join("child")).unwrap();
    std::fs::write(root.join("child/private.txt"), "PRIVATE").unwrap();
    std::fs::write(root.join(".hidden"), "PRIVATE").unwrap();
    let path = root.join("name.txt");
    let body = "α\n~~~~\n/goal private verbatim\r\n  ";
    std::fs::write(&path, body).unwrap();
    let file = runtime
        .pick_local_context_with(&key, None, false, |reply| {
            reply(Some(FilePath::Path(path.clone())))
        })
        .await
        .unwrap()
        .unwrap();
    let listing = runtime
        .pick_local_context_with(&key, None, true, |reply| {
            reply(Some(FilePath::Path(root.clone())))
        })
        .await
        .unwrap()
        .unwrap();
    let names = "child/\nname.txt";
    assert_eq!(
        serde_json::to_value(&file).unwrap(),
        json!({"name":"name.txt","media_type":FILE_TYPE,"data":body,"size":body.len()})
    );
    assert_eq!(
        serde_json::to_value(&listing).unwrap(),
        json!({"name":"folder","media_type":DIRECTORY_TYPE,"data":names,"size":names.len()})
    );
    std::fs::write(&path, "REPLACED").unwrap();
    assert!(runtime.bootstrap().await.unwrap().messages.is_empty());
    assert!(provider.requests().is_empty());

    let data = opencode_core::image::encode_base64(b"%PDF-1.4\n%%EOF\n");
    let pdf = json!({"media_type":"application/pdf","name":"report.pdf","data":data});
    let image = json!({"media_type":"image/png","name":"image.png","data":TEST_PNG_BASE64});
    let forged = json!({"media_type":DIRECTORY_TYPE,"name":"folder","data":"../PRIVATE"});
    let bad = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt":"test","attachments":[image,forged]}),
    )
    .unwrap_err();
    assert_eq!(bad, "Could not read this folder listing.");
    assert!(runtime.bootstrap().await.unwrap().messages.is_empty());
    assert!(provider.requests().is_empty());

    let sent = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt":"compare","attachments":[pdf,listing,image,file]}),
    )
    .unwrap();
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let mut text = "compare".to_owned();
    LocalContext::from_payload(DIRECTORY_TYPE, "folder", names.to_owned())
        .unwrap()
        .append_to(&mut text);
    LocalContext::file("name.txt", body.to_owned())
        .unwrap()
        .append_to(&mut text);
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;
    let calls = provider.requests();
    let title = calls
        .iter()
        .find(|r| r.contains("You create short titles"))
        .unwrap();
    assert!(title.contains("compare") && title.contains("[Local file attachment]"));
    assert!(
        !title.contains("private verbatim")
            && !title.contains("name.txt")
            && !title.contains("child/")
    );
    let requests = t91_turn_requests(&provider);
    assert_eq!(requests.len(), 1);
    let request: Value = serde_json::from_str(&requests[0]).unwrap();
    let user = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|msg| msg["role"] == "user")
        .unwrap();
    assert_eq!(
        user["content"],
        json!([
            {"type":"text","text":text},
            {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":data}},
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":TEST_PNG_BASE64}}
        ])
    );
    let loaded = invoke_ipc(
        &webview,
        "load_session",
        json!({"sessionId":sent["session_id"]}),
    )
    .unwrap();
    assert_eq!(
        loaded["messages"][0]["parts"][0],
        json!({"type":"text","text":text})
    );
    assert_eq!(loaded["messages"][0]["parts"][1]["type"], "document");
    assert_eq!(loaded["messages"][0]["parts"][2]["type"], "image");
    let sent_again = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt":"","attachments":[file]}),
    )
    .unwrap();
    assert_eq!(sent["session_id"], sent_again["session_id"]);
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let loaded = invoke_ipc(
        &webview,
        "load_session",
        json!({"sessionId":sent["session_id"]}),
    )
    .unwrap();
    let expected = LocalContext::file("name.txt", body.to_owned())
        .unwrap()
        .formatted();
    assert_eq!(
        loaded["messages"][2]["parts"],
        json!([{"type":"text","text":expected}])
    );
    assert!(!loaded["messages"].to_string().contains("REPLACED"));
    runtime.shutdown().await;
    provider.shutdown().await;
}
