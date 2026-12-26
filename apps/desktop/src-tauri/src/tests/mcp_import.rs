use super::*;

const REVIEWED: &str = r#"{"mcp":{"servers":{"tool":{
    "type":"local","command":["reviewed"],"disabled":true,
    "environment":{"API_KEY":"secret-original"},"timeout":{"startup":100}
}}}}"#;
const ORIGINAL: &str = "future_key = 'keep'\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_import_rejects_replaced_file_without_installing_the_substitution() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let destination = &fixture.paths.global_config;
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(destination, ORIGINAL).unwrap();
    let path = fixture._root.path().join("opencode.jsonc");
    let path = path.to_str().unwrap();
    let (runtime, _sink) = start_runtime(&fixture).await;
    let workspace = workspace_key(&fixture.workspace);
    for replacement in [
        REVIEWED.replace("reviewed", "substituted"),
        REVIEWED.replace("secret-original", "secret-replaced"),
        REVIEWED.replace("100", "101"),
        format!("/* unrelated comment */{REVIEWED}"),
    ] {
        std::fs::write(path, REVIEWED).unwrap();
        let preview = runtime
            .preview_opencode_mcp_import(path, &workspace, None)
            .await
            .unwrap();
        assert_eq!(preview.servers[0].summary, "reviewed");
        std::fs::write(path, replacement).unwrap();
        let result = runtime
            .apply_opencode_mcp_import(preview.review_id, &["tool".into()])
            .await;
        assert!(result.is_err(), "substitution must be rejected");
        assert_eq!(result.unwrap_err(), crate::app::mcp_import::CHANGED);
        assert_eq!(std::fs::read_to_string(destination).unwrap(), ORIGINAL);
        std::fs::write(path, REVIEWED).unwrap();
        assert!(runtime
            .apply_opencode_mcp_import(preview.review_id, &["tool".into()])
            .await
            .is_err());
    }
    assert_eq!(std::fs::read_to_string(destination).unwrap(), ORIGINAL);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn mcp_import_is_bound_to_config_bytes_deadline_document_and_displayed_chat() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let destination = &fixture.paths.global_config;
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(destination, ORIGINAL).unwrap();
    let path = fixture._root.path().join("opencode.jsonc");
    let path = path.to_str().unwrap();
    std::fs::write(path, REVIEWED).unwrap();
    let (runtime, _sink) = start_runtime(&fixture).await;
    let workspace = workspace_key(&fixture.workspace);
    let review = || runtime.preview_opencode_mcp_import(path, &workspace, None);
    let names = ["tool".to_string()];
    let apply = |id| runtime.apply_opencode_mcp_import(id, &names);
    let changed = crate::app::mcp_import::CHANGED;

    assert_eq!(
        runtime
            .preview_opencode_mcp_import(path, "wrong", None)
            .await
            .unwrap_err(),
        changed
    );
    assert_eq!(
        runtime
            .preview_opencode_mcp_import(path, &workspace, Some(Uuid::new_v4()))
            .await
            .unwrap_err(),
        changed
    );
    let id = review().await.unwrap().review_id;
    let new_text = format!("{ORIGINAL}\n");
    std::fs::write(destination, &new_text).unwrap();
    assert_eq!(apply(id).await.unwrap_err(), changed);
    assert_eq!(std::fs::read_to_string(destination).unwrap(), new_text);

    let id = review().await.unwrap().review_id;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(601)).await;
    tokio::time::resume();
    assert_eq!(apply(id).await.unwrap_err(), changed);

    let id = review().await.unwrap().review_id;
    runtime.disconnect_reviews(false);
    assert_eq!(apply(id).await.unwrap_err(), changed);

    let id = review().await.unwrap().review_id;
    runtime.new_session().await.unwrap();
    assert_eq!(apply(id).await.unwrap_err(), changed);
    assert_eq!(std::fs::read_to_string(destination).unwrap(), new_text);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_import_ipc_is_main_only_cancelable_and_single_use() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let destination = &fixture.paths.global_config;
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(destination, ORIGINAL).unwrap();
    let path = fixture._root.path().join("opencode.jsonc");
    std::fs::write(
        &path,
        r#"{"mcp":{"tool":{"type":"remote","url":"https://example.org","disabled":true}}}"#,
    )
    .unwrap();
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    app.manage(Arc::clone(&runtime));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let other = WebviewWindowBuilder::new(&app, "secondary", Default::default())
        .build()
        .unwrap();
    let owner =
        json!({"path":path,"workspacePath":workspace_key(&fixture.workspace),"sessionId":null});
    let preview = |window| invoke_ipc(window, "preview_opencode_mcp_import", owner.clone());
    let apply = |window, id: &Value| {
        invoke_ipc(
            window,
            "apply_opencode_mcp_import",
            json!({"reviewId":id,"names":["tool"]}),
        )
    };
    let cancel = |window, id: &Value| {
        invoke_ipc(window, "cancel_opencode_mcp_import", json!({"reviewId":id}))
    };

    assert!(preview(&other).is_err());
    assert!(invoke_ipc(
        &main,
        "apply_opencode_mcp_import",
        json!({"path":path,"names":["tool"]})
    )
    .is_err());
    let first = preview(&main).unwrap();
    let mut keys: Vec<_> = first
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["file_name", "notices", "path", "review_id", "servers"]
    );
    let a = &first["review_id"];
    assert!(Uuid::parse_str(a.as_str().unwrap()).is_ok());
    cancel(&main, a).unwrap();
    assert!(apply(&main, a).is_err());

    let previous = preview(&main).unwrap();
    let fresh = preview(&main).unwrap();
    let id = &fresh["review_id"];
    assert_ne!(id, &previous["review_id"]);
    assert!(apply(&main, &previous["review_id"]).is_err());
    cancel(&main, &previous["review_id"]).unwrap();
    assert!(apply(&other, id).is_err());
    assert!(cancel(&other, id).is_err());
    assert!(apply(&main, &json!(Uuid::new_v4())).is_err());
    assert_eq!(std::fs::read_to_string(destination).unwrap(), ORIGINAL);
    assert_eq!(apply(&main, id).unwrap()["imported"], json!(["tool"]));
    let installed = std::fs::read_to_string(destination).unwrap();
    assert!(installed.contains("https://example.org"));
    assert!(apply(&main, id).is_err());
    assert_eq!(std::fs::read_to_string(destination).unwrap(), installed);
    runtime.shutdown().await;
    provider.shutdown().await;
}
