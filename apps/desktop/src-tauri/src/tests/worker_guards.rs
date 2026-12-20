use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_views_cannot_rename_move_rewind_or_restore_files_through_legacy_commands() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let key = workspace_key(&fixture.workspace);
    let target = workspace_key(&fixture.add_workspace("elsewhere"));
    create_history_session(&fixture, &target, "Other project");
    let (app, _) = start_runtime(&fixture).await;
    let first = app.new_session().await.unwrap().session.id;
    let child = create_history_child(&fixture, &key, "General", first);
    let worker = create_history_child(&fixture, &key, "Explore", child);
    let repo =
        opencode_storage::repository::SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let note = opencode_core::Message::text(
        worker,
        Role::User,
        "worker task",
        opencode_core::now_millis(),
    );
    repo.append_message(&note).unwrap();
    let before = repo.get_session(worker).unwrap();
    let worker_id = worker.to_string();
    app.load_session(&worker_id).await.unwrap();
    assert_eq!(
        app.rename_session("renamed by mistake").await.unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );
    assert_eq!(
        app.rewind_session_to_message(&worker_id, &note.id.to_string())
            .await
            .unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );
    assert_eq!(
        app.prepare_session_move(&worker_id, &target)
            .await
            .unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );
    assert_eq!(
        app.move_session(&worker_id, &target).await.unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );
    for id in [
        None,
        Some(worker_id.as_str()),
        Some(first.to_string().as_str()),
    ] {
        assert_eq!(
            app.undo_snapshot(id).await.unwrap_err(),
            crate::app::WORKER_TRANSCRIPT
        );
        assert_eq!(
            app.redo_snapshot(id).await.unwrap_err(),
            crate::app::WORKER_TRANSCRIPT
        );
    }
    let unrelated = app.new_session().await.unwrap().session.id;
    assert_ne!(unrelated, first);
    assert_eq!(
        app.undo_snapshot(Some(&worker_id)).await.unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );
    assert_eq!(
        app.redo_snapshot(Some(&worker_id)).await.unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );

    // An explicit operation from the genuine root reaches the normal
    // history check. The original General-edit test exercises a real undo.
    app.load_session(&first.to_string()).await.unwrap();
    assert_eq!(
        app.redo_snapshot(Some(&worker_id)).await.unwrap_err(),
        "Nothing to redo."
    );
    assert_eq!(repo.get_session(worker).unwrap(), before);
    assert_eq!(repo.load_messages(worker).unwrap(), vec![note]);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_foreign_parent_cannot_connect_a_worker_to_local_workspace_history() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let key = workspace_key(&fixture.workspace);
    let foreign = workspace_key(&fixture.add_workspace("external"));
    let (app, _) = start_runtime(&fixture).await;
    let root = app.new_session().await.unwrap().session.id;
    let other = create_history_child(&fixture, &foreign, "Other project", root);
    let id = create_history_child(&fixture, &key, "Local worker", other).to_string();
    assert_eq!(
        app.undo_snapshot(Some(&id)).await.unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );
    assert_eq!(
        app.redo_snapshot(Some(&id)).await.unwrap_err(),
        crate::app::WORKER_TRANSCRIPT
    );
    assert_eq!(app.bootstrap().await.unwrap().session.unwrap().id, root);
    app.shutdown().await;
    provider.shutdown().await;
}
