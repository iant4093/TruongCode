use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_viewer_scopes_plain_reads_media_stats_and_retries_across_projects() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let next = fixture.add_workspace("second-viewer");
    fixture.write_workspace_file("same.txt", "project one");
    std::fs::write(next.join("same.txt"), "project two").expect("second");
    for root in [fixture.workspace_root(), next.as_path()] {
        std::fs::write(root.join("image.png"), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").expect("png");
    }
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("app");
    let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("main");
    let old = host.bootstrap().await.expect("bootstrap").workspace_path;
    let read = |path: &str, workspace: &str| {
        invoke_ipc(
            &main,
            "read_workspace_file",
            json!({"path":path,"viewerWorkspace":workspace}),
        )
    };
    let media = |workspace: &str| {
        invoke_ipc(
            &main,
            "read_workspace_media",
            json!({"path":"image.png","expectedWorkspace":workspace}),
        )
    };
    let stat = |workspace: &str| {
        invoke_ipc(
            &main,
            "workspace_file_stat",
            json!({"path":"same.txt","expectedWorkspace":workspace}),
        )
    };
    assert_eq!(
        read("same.txt", &old).expect("text")["content"],
        "project one"
    );
    assert_eq!(read("image.png", &old).expect("binary")["binary"], true);
    assert_eq!(media(&old).expect("image")["mime"], "image/png");
    assert_eq!(stat(&old).expect("stat")["exists"], true);
    assert!(read("../same.txt", &old).is_err());
    assert!(invoke_ipc(
        &main,
        "read_workspace_file",
        json!({"path":"image.png","expectedWorkspace":old})
    )
    .is_err());
    assert!(invoke_ipc(
        &main,
        "read_workspace_file",
        json!({"path":"same.txt","expectedWorkspace":old,"viewerWorkspace":old})
    )
    .is_err());
    host.open_workspace(&next.to_string_lossy())
        .await
        .expect("switch");
    for workspace in [&old[..], "", "other"] {
        for result in [
            read("same.txt", workspace),
            media(workspace),
            stat(workspace),
        ] {
            let err = result.expect_err("scope must fail");
            assert!(err
                .as_str()
                .is_some_and(|e| e.contains("workspace changed")));
        }
    }
    let key = host
        .bootstrap()
        .await
        .expect("new workspace")
        .workspace_path;
    assert_eq!(
        read("same.txt", &key).expect("new")["content"],
        "project two"
    );
    assert_eq!(stat(&key).expect("stat")["exists"], true);
    assert_eq!(media(&key).expect("media")["mime"], "image/png");
    host.shutdown().await;
    provider.shutdown().await;
}
