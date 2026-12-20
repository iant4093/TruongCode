use super::*;
use opencode_storage::{
    fork_origin::{ForkBoundary, ForkOrigin},
    repository::{NewSession, SqliteRepository},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_ancestry_in_sessions_navigates_both_directions_without_leaving_the_workspace() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("Reviewed"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .unwrap();
    let (runtime, sink) = start_runtime(&fixture).await;
    app.manage(runtime.clone());
    let win = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let from = runtime.new_session().await.unwrap().session.id;
    runtime.rename_session("Design").await.unwrap();
    runtime.send_prompt("Read the brief").await.unwrap();
    wait_for_turn_finished(&sink, from, EVENT_TIMEOUT).await;
    let view = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let root = view.workspace_path;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let history = db.load_messages(from).unwrap();
    let expected = ForkOrigin {
        session_id: from,
        boundary: ForkBoundary::Through {
            message_id: history.last().unwrap().id,
        },
        copied_messages: history.len() as u64,
    };
    let snapshot = runtime.fork_session(Some(&from.to_string())).await.unwrap();
    let fork = snapshot.session.as_ref().unwrap();
    let id = fork.id;
    assert_eq!(fork.fork_origin, Some(expected));
    assert_eq!(fork.parent_id, None);
    assert_eq!(
        snapshot
            .sessions
            .iter()
            .find(|r| r.id == id)
            .unwrap()
            .fork_origin,
        Some(expected)
    );
    let unrelated = db
        .create_session(&NewSession::new(&root, TEST_MODEL))
        .unwrap()
        .id;
    let worker = db
        .create_session(&NewSession::new(&root, TEST_MODEL).with_parent_id(from))
        .unwrap()
        .id;
    let follow = |target: Uuid, source: Uuid, workspace: &str| {
        invoke_ipc(
            &win,
            "load_fork_relative",
            json!({"sessionId":target,"fromSessionId":source,"workspace":workspace}),
        )
    };
    assert!(follow(from, id, "wrong").is_err());
    assert!(follow(from, unrelated, &root).is_err());
    assert!(follow(unrelated, id, &root).is_err());
    assert!(follow(worker, id, &root).is_err());
    assert!(follow(id, id, &root).is_err());
    assert_eq!(runtime.bootstrap().await.unwrap().session.unwrap().id, id);
    let parent = follow(from, id, &root).unwrap();
    assert_eq!(parent["session"]["id"], json!(from));
    assert!(parent["session"].get("fork_origin").is_none());
    assert!(follow(worker, from, &root).is_err());
    let detail = follow(id, from, &root).unwrap();
    assert_eq!(detail["session"]["fork_origin"], json!(expected));
    assert!(follow(id, from, &root).is_err());
    let secondary = fixture.add_workspace("secondary");
    db.move_session_to_workspace(from, secondary.to_string_lossy())
        .unwrap();
    assert!(follow(from, id, &root).is_err());
    let view = runtime.bootstrap().await.unwrap();
    assert_eq!(view.workspace_path, root);
    assert_eq!(view.session.unwrap().fork_origin, None);
    assert!(view.sessions.iter().all(|s| s.fork_origin.is_none()));
    assert_eq!(non_title_requests(&provider).len(), 1);
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_origin_open_rebuilds_the_correct_model_and_drops_deleted_links() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let source = app.new_session().await.unwrap().session.id;
    let fork = app.fork_session(Some(&source.to_string())).await.unwrap();
    let id = fork.session.unwrap().id;
    let db = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    db.update_session_model(source, CHEAP_MODEL).unwrap();
    let loaded = app
        .load_fork_relative(&source.to_string(), &id.to_string(), &fork.workspace_path)
        .await
        .unwrap();
    assert_eq!(loaded.model_id, CHEAP_MODEL);
    let child = app
        .load_fork_relative(&id.to_string(), &source.to_string(), &fork.workspace_path)
        .await
        .unwrap();
    assert_eq!(child.model_id, TEST_MODEL);
    assert!(
        matches!(child.session.fork_origin,Some(ForkOrigin{session_id,boundary:ForkBoundary::Empty,copied_messages:0}) if session_id==source)
    );
    db.delete_session(source).unwrap();
    let err = app
        .load_fork_relative(&source.to_string(), &id.to_string(), &fork.workspace_path)
        .await
        .unwrap_err();
    assert_eq!(err, "These chats are no longer linked in this workspace.");
    let session = app.bootstrap().await.unwrap().session.unwrap();
    assert_eq!(session.id, id);
    assert_eq!(session.fork_origin, None);
    assert!(provider.requests().is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}
