use super::*;
use opencode_storage::repository::{NewSession, SqliteRepository};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_prune_only_deletes_abandoned_chats_in_the_displayed_project() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let db = SqliteRepository::open(opencode_tui::runtime::database_path(&fixture.paths)).unwrap();
    let active = runtime.new_session().await.unwrap().session;
    let workspace = runtime.bootstrap().await.unwrap().workspace_path;
    let local = NewSession::new(&workspace, TEST_MODEL);
    let abandoned = db.create_session(&local).unwrap();
    let held = db.create_session(&local).unwrap();
    let parent = db.create_session(&local).unwrap();
    let worker = db.create_session(&local.with_parent_id(parent.id)).unwrap();
    let foreign = db
        .create_session(&NewSession::new(format!("{workspace}/sibling"), TEST_MODEL))
        .unwrap();

    // Home still needs all projects' visibility metadata.
    let before = runtime.list_empty_sessions().await.unwrap();
    assert_eq!(before.len(), 4);
    for id in [foreign.id, active.id, abandoned.id, held.id] {
        assert!(before.contains(&id.to_string()));
    }
    let removed = runtime
        .prune_empty_sessions(&[
            "not-an-id".to_owned(),
            format!(" {} ", held.id),
            held.id.to_string(),
        ])
        .await
        .unwrap();
    assert_eq!(removed, [abandoned.id.to_string()]);
    for id in [active.id, parent.id, worker.id, held.id, foreign.id] {
        assert!(db.get_session(id).unwrap().is_some());
    }
    assert_eq!(
        runtime.prune_empty_sessions(&[]).await.unwrap(),
        [held.id.to_string()]
    );
    assert_eq!(db.get_session(foreign.id).unwrap(), Some(foreign));
    assert!(db.get_session(active.id).unwrap().is_some());
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_turn_defers_empty_cleanup_until_the_host_is_idle() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("later"),
        Duration::from_secs(5),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _) = start_runtime(&fixture).await;
    let abandoned = runtime.new_session().await.unwrap().session;
    let visible = runtime.new_session().await.unwrap().session;
    let other = runtime.new_session().await.unwrap().session;
    runtime.send_prompt("start").await.unwrap();
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    runtime.load_session(&visible.id.to_string()).await.unwrap();
    let view = runtime.bootstrap().await.unwrap();
    assert!(!view.busy);
    assert!(view.running_session_ids.contains(&other.id.to_string()));
    assert!(runtime.prune_empty_sessions(&[]).await.unwrap().is_empty());
    assert!(runtime
        .cancel_session_turn(&other.id.to_string())
        .await
        .unwrap());
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        runtime.prune_empty_sessions(&[]).await.unwrap(),
        [abandoned.id.to_string()]
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}
