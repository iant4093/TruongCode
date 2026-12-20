use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_move_binds_chat_family_and_counts_and_consumes_the_token_only_once() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let src = workspace_key(&fixture.workspace);
    let to = workspace_key(&fixture.add_workspace("Review Work"));
    create_history_session(&fixture, &to, "Existing chat");
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let owner = id.to_string();
    let worker = create_history_child(&fixture, &src, "Worker", id);
    add_snapshot_row(&fixture, worker, "tree-one", 100);
    let review = app.prepare_session_move(&owner, &to).await.unwrap();
    assert_eq!(
        (
            review.session_id,
            review.source.as_str(),
            review.destination.as_str()
        ),
        (id, src.as_str(), to.as_str())
    );
    assert_eq!((review.workers, review.snapshots), (1, 1));
    assert_eq!(
        session_row_workspace(&fixture, id).as_deref(),
        Some(src.as_str())
    );

    // This append doesn't require changing the root timestamp.
    add_snapshot_row(&fixture, worker, "tree-two", 101);
    let error = app
        .move_checked(&owner, &to, Some(review.review_id))
        .await
        .unwrap_err();
    assert!(error.contains("changed"), "{error}");
    assert_eq!(snapshot_rows(&fixture, worker), 2);
    assert_eq!(
        session_row_workspace(&fixture, worker).as_deref(),
        Some(src.as_str())
    );
    let next = app.prepare_session_move(&owner, &to).await.unwrap();
    assert_eq!(next.snapshots, 2);
    assert_ne!(review.review_id, next.review_id);
    assert!(app
        .move_checked(&owner, &to, Some(review.review_id))
        .await
        .is_err());
    let moved = app
        .move_checked(&owner, &to, Some(next.review_id))
        .await
        .unwrap();
    assert_eq!(moved.workspace_path, to);
    assert_eq!(moved.session.as_ref().unwrap().id, id);
    assert_eq!(snapshot_rows(&fixture, worker), 0);
    assert_eq!(
        session_row_workspace(&fixture, worker).as_deref(),
        Some(to.as_str())
    );
    assert!(app
        .move_checked(&owner, &to, Some(next.review_id))
        .await
        .is_err());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_move_rejects_replaced_directories_wrong_targets_and_superseded_reviews() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let src = workspace_key(&fixture.workspace);
    let folder = fixture.add_workspace("project-a");
    let first = workspace_key(&folder);
    let second = workspace_key(&fixture.add_workspace("project-b"));
    create_history_session(&fixture, &first, "First");
    create_history_session(&fixture, &second, "Second");
    let (app, _) = start_runtime(&fixture).await;
    let id = app.new_session().await.unwrap().session.id;
    let owner = id.to_string();
    let stale = app.prepare_session_move(&owner, &first).await.unwrap();
    let current = app.prepare_session_move(&owner, &second).await.unwrap();
    assert!(app
        .move_checked(&owner, &first, Some(stale.review_id))
        .await
        .is_err());
    app.discard_session_move(current.review_id).await;
    assert!(app
        .move_checked(&owner, &second, Some(current.review_id))
        .await
        .is_err());
    let mismatched = app.prepare_session_move(&owner, &first).await.unwrap();
    assert!(app
        .move_checked(&owner, &second, Some(mismatched.review_id))
        .await
        .is_err());
    let replaced = app.prepare_session_move(&owner, &first).await.unwrap();
    std::fs::rename(&folder, folder.with_file_name("project-moved")).unwrap();
    std::fs::create_dir(&folder).unwrap();
    assert!(app
        .move_checked(&owner, &first, Some(replaced.review_id))
        .await
        .is_err());
    assert_eq!(
        session_row_workspace(&fixture, id).as_deref(),
        Some(src.as_str())
    );
    assert_eq!(app.bootstrap().await.unwrap().workspace_path, src);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_move_ipc_cannot_skip_or_replay_a_review() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let destination = workspace_key(&fixture.add_workspace("Known destination"));
    create_history_session(&fixture, &destination, "Known chat");
    let shell = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(shell.handle().clone()));
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    shell.manage(Arc::clone(&runtime));
    let window = WebviewWindowBuilder::new(&shell, "main", Default::default())
        .build()
        .unwrap();
    let session = runtime.new_session().await.unwrap().session.id;
    let mut args = json!({"sessionId":session,"workspacePath":destination});
    assert!(invoke_ipc(&window, "move_session", args.clone()).is_err());
    let token = invoke_ipc(&window, "prepare_session_move", args.clone()).unwrap();
    assert_eq!(token["session_id"], session.to_string());
    assert_eq!(token["destination"], destination);
    assert_eq!(token["workers"], 0);
    assert_eq!(token["snapshots"], 0);
    assert!(Uuid::parse_str(token["review_id"].as_str().unwrap()).is_ok());
    args["reviewId"] = token["review_id"].clone();
    invoke_ipc(
        &window,
        "discard_session_move",
        json!({"reviewId":args["reviewId"]}),
    )
    .unwrap();
    assert!(invoke_ipc(&window, "move_session", args.clone()).is_err());
    assert_eq!(
        runtime.bootstrap().await.unwrap().workspace_path,
        workspace_key(&fixture.workspace)
    );
    let next = invoke_ipc(&window, "prepare_session_move", args.clone()).unwrap();
    args["reviewId"] = next["review_id"].clone();
    let moved = invoke_ipc(&window, "move_session", args.clone()).unwrap();
    assert_eq!(moved["workspace_path"], destination);
    assert!(invoke_ipc(&window, "move_session", args).is_err());
    runtime.shutdown().await;
    provider.shutdown().await;
}
