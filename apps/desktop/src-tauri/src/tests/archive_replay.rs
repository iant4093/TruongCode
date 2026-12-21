use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archive_replay_ipc_checks_the_window_and_every_owner_without_switching() {
    use opencode_storage::repository::SqliteRepository;

    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let here = workspace_key(&fixture.workspace);
    let other = workspace_key(&fixture.add_workspace("Other project"));
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let active = runtime.new_session().await.unwrap().session;
    let first = create_history_session(&fixture, &here, "First");
    let second = create_history_session(&fixture, &other, "Second");
    let cli = SqliteRepository::open(opencode_tui::runtime::database_path(&fixture.paths)).unwrap();
    let owners = [first, second].map(|id| {
        invoke_ipc(
            &window,
            "set_session_archived",
            json!({"sessionId":id, "archived":true}),
        )
        .unwrap();
        let row = cli.get_session(id).unwrap().unwrap();
        (id, row.workspace_path, row.created_at)
    });
    let call = |args| invoke_ipc(&window, "replay_session_archives", args);
    let replay = |workspace: &str, archived: bool| {
        call(json!({
            "expectedWorkspace": workspace, "owners": owners, "archived": archived
        }))
        .unwrap()
    };
    let before = cli.session_archives().unwrap();
    assert!(call(json!({"owners": owners, "archived": false})).is_err());
    assert!(
        call(json!({"expectedWorkspace":here,"owners":[["bad",here,1]],"archived":false})).is_err()
    );
    assert_eq!(replay("", false), json!(false));
    assert_eq!(replay(&other, false), json!(false));
    let mut wrong = owners.clone();
    wrong[1].2 += 1;
    assert_eq!(
        call(json!({"expectedWorkspace":here,"owners":wrong,"archived":false})).unwrap(),
        json!(false)
    );
    assert_eq!(cli.session_archives().unwrap(), before);
    assert_eq!(replay(&here, false), json!(true));
    for id in [first, second] {
        assert_eq!(cli.session_archives().unwrap().get(&id), Some(&false));
    }
    assert_eq!(replay(&here, true), json!(true));
    assert_eq!(cli.session_archives().unwrap(), before);
    cli.set_session_archived(second, false).unwrap();
    assert_eq!(replay(&here, false), json!(false));
    assert_eq!(cli.session_archives().unwrap().get(&first), Some(&true));
    let snapshot = runtime.bootstrap().await.unwrap();
    assert_eq!(snapshot.workspace_path, here);
    assert_eq!(snapshot.session.unwrap().id, active.id);
    assert_eq!(provider.request_count(), 0);
    runtime.shutdown().await;
    provider.shutdown().await;
}
