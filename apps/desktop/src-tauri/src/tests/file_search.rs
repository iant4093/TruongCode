use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_search_ipc_is_scoped_and_honors_out_of_order_cancellation() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("needle.txt", "sample");
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("app");
    let host = AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await;
    let key = host.bootstrap().await.expect("bootstrap").workspace_path;
    app.manage(Arc::clone(&host));
    let main = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("main");
    let other = WebviewWindowBuilder::new(&app, "another", Default::default())
        .build()
        .expect("other");
    let consumer = uuid::Uuid::new_v4();
    let token = |sequence: u64| json!({"consumer":consumer,"sequence":sequence});
    let args =
        |sequence: u64| json!({"query":"needle","expectedWorkspace":key,"request":token(sequence)});
    let command = "search_workspace_files";
    let cancel = "cancel_workspace_file_search";
    let stop = json!({"request":token(2)});
    assert!(invoke_ipc(&other, command, args(1)).is_err());
    assert!(invoke_ipc(&other, cancel, stop.clone()).is_err());
    assert!(invoke_ipc(&main, command, json!({"query":"needle","request":token(1)})).is_err());
    assert!(invoke_ipc(
        &main,
        command,
        json!({"query":"needle","expectedWorkspace":"other","request":token(1)})
    )
    .is_err());
    assert!(invoke_ipc(&main, command, args(0)).is_err());
    assert_eq!(
        invoke_ipc(&main, command, args(1)).expect("matched")[0]["path"],
        "needle.txt"
    );
    invoke_ipc(&main, cancel, stop.clone()).expect("cancel overtakes search");
    assert!(invoke_ipc(&main, command, args(2)).is_err());
    assert!(invoke_ipc(&main, command, args(1)).is_err());
    assert_eq!(
        invoke_ipc(&main, command, args(3)).expect("next")[0]["path"],
        "needle.txt"
    );
    invoke_ipc(&main, cancel, stop).expect("late cancel");
    assert_eq!(
        invoke_ipc(&main, command, args(4)).expect("fresh")[0]["path"],
        "needle.txt"
    );
    assert!(invoke_ipc(&main, command, json!({"query":"x".repeat(32769)})).is_err());
    host.shutdown().await;
    provider.shutdown().await;
}
