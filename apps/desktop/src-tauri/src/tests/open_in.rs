use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_path_new_directory_never_receives_an_old_open_action() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("entry.txt", "before");
    let runtime = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    let key = runtime.bootstrap().await.unwrap().workspace_path;
    let root = fixture.workspace_root();
    let saved = root.with_file_name("parked");
    std::fs::rename(root, &saved).unwrap();
    std::fs::create_dir(root).unwrap();
    fixture.write_workspace_file("entry.txt", "after");
    let error = runtime
        .dispatch_open_in(
            key.clone(),
            |_| panic!("never inspect a replacement root"),
            |_: ()| -> Result<(), String> { panic!("never launch") },
        )
        .await
        .unwrap_err();
    assert!(error.contains("project changed"), "{error}");
    std::fs::remove_file(root.join("entry.txt")).unwrap();
    std::fs::remove_dir(root).unwrap();
    std::fs::rename(saved, root).unwrap();
    let result = runtime
        .dispatch_open_in(
            key,
            |path| crate::open_in::prepare_editor(path, Some("entry.txt"), Some("system")),
            |_| Ok("mock editor"),
        )
        .await
        .unwrap();
    assert_eq!(result, "mock editor");
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_open_cannot_outlive_reload_switch_or_shutdown() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let other = fixture.add_workspace("second");
    let runtime = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    for change in ["reload", "switch", "shutdown"] {
        let key = runtime.bootstrap().await.unwrap().workspace_path;
        let worker = runtime.clone();
        let (started, ready) = tokio::sync::oneshot::channel();
        let (resume, paused) = std::sync::mpsc::channel();
        let task = tokio::spawn(async move {
            worker
                .dispatch_open_in(
                    key,
                    move |root| {
                        let prepared = crate::open_in::prepare_reveal(root, None)?;
                        started.send(()).unwrap();
                        paused.recv_timeout(EVENT_TIMEOUT).unwrap();
                        Ok(prepared)
                    },
                    |_| Ok("mock reveal"),
                )
                .await
        });
        tokio::time::timeout(EVENT_TIMEOUT, ready)
            .await
            .unwrap()
            .unwrap();
        match change {
            "reload" => {
                runtime
                    .open_workspace(fixture.workspace_root().to_str().unwrap())
                    .await
                    .unwrap();
            }
            "switch" => {
                runtime
                    .open_workspace(other.to_str().unwrap())
                    .await
                    .unwrap();
            }
            _ => runtime.shutdown().await,
        }
        resume.send(()).unwrap();
        let error = task.await.unwrap().unwrap_err();
        assert!(error.contains("project changed"), "{change}: {error}");
    }
    provider.shutdown().await;
}
