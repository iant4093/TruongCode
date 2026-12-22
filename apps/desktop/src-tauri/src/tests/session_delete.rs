use super::*;
use opencode_storage::repository::SqliteRepository;

pub(super) fn request(
    fixture: &WorkspaceFixture,
    members: &[Uuid],
    parents: &[Uuid],
) -> crate::app::SessionDeleteRequest {
    let repo = SqliteRepository::open(import_file_path(fixture)).unwrap();
    let identities = |ids: &[Uuid]| {
        ids.iter().map(|id|{
            let row=repo.get_session(*id).unwrap().unwrap();
            json!({"id":id,"parent_id":row.parent_id,"title":row.title,"created_at":row.created_at,"updated_at":row.updated_at})
        }).collect::<Vec<_>>()
    };
    serde_json::from_value(json!({"workspace":workspace_key(&fixture.workspace),
        "members":identities(members),"parents":identities(parents)}))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_reviews_reject_new_workers_foreign_edges_and_worker_messages_without_losing_local_history(
) {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let keep = app.new_session().await.unwrap().session.id;
    let here = workspace_key(&fixture.workspace);
    let root = create_history_session(&fixture, &here, "Owner");
    let worker = create_history_child(&fixture, &here, "Worker", root);
    app.set_session_archived(&root.to_string(), true)
        .await
        .unwrap();
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    let owner = root.to_string();
    let stale = request(&fixture, &[root, worker], &[]);
    repo.update_session_title(worker, "A different worker")
        .unwrap();
    assert!(app
        .prepare_session_delete(&owner, stale, None)
        .await
        .is_err());
    assert!(app
        .prepare_session_delete(&owner, request(&fixture, &[root], &[]), None)
        .await
        .is_err());
    let prepare =
        || app.prepare_session_delete(&owner, request(&fixture, &[root, worker], &[]), None);
    let ticket = prepare().await.unwrap();
    repo.append_message(&Message::text(worker, Role::User, "private history", 7))
        .unwrap();
    let error = app
        .delete_reviewed_session(&owner, ticket)
        .await
        .unwrap_err();
    assert!(
        error.contains("changed") && !error.contains("private history"),
        "{error}"
    );
    assert!(app.delete_reviewed_session(&owner, ticket).await.is_err());
    let ticket = prepare().await.unwrap();
    let late = create_history_child(&fixture, &here, "Late worker", worker);
    assert!(app.delete_reviewed_session(&owner, ticket).await.is_err());
    let ticket = app
        .prepare_session_delete(&owner, request(&fixture, &[root, worker, late], &[]), None)
        .await
        .unwrap();
    let foreign = create_history_child(&fixture, "/another/project", "Foreign child", late);
    assert!(app.delete_reviewed_session(&owner, ticket).await.is_err());
    assert!(app
        .prepare_session_delete(
            &owner,
            request(&fixture, &[root, worker, late, foreign], &[]),
            None
        )
        .await
        .is_err());
    for id in [keep, root, worker, late, foreign] {
        assert!(repo.get_session(id).unwrap().is_some());
    }
    assert!(repo.session_archives().unwrap()[&root]);
    assert_eq!(repo.load_messages(worker).unwrap().len(), 1);
    assert_eq!(app.snapshot().await.unwrap().session.unwrap().id, keep);
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_worker_review_checks_parent_and_spares_owner_siblings_and_fallback() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let owner = app.new_session().await.unwrap().session.id;
    let here = workspace_key(&fixture.workspace);
    let worker = create_history_child(&fixture, &here, "Worker", owner);
    let sibling = create_history_child(&fixture, &here, "Sibling", owner);
    let child = create_history_child(&fixture, &here, "Child", worker);
    let id = worker.to_string();
    let repo = SqliteRepository::open(import_file_path(&fixture)).unwrap();
    assert!(app
        .prepare_session_delete(&id, request(&fixture, &[worker, child], &[]), None)
        .await
        .is_err());
    let prepare =
        || app.prepare_session_delete(&id, request(&fixture, &[worker, child], &[owner]), None);
    let first = prepare().await.unwrap();
    repo.update_session_title(owner, "New owner title").unwrap();
    assert!(app.delete_reviewed_session(&id, first).await.is_err());
    app.load_session(&child.to_string()).await.unwrap();
    let second = prepare().await.unwrap();
    app.load_session(&owner.to_string()).await.unwrap();
    let result = app.delete_reviewed_session(&id, second).await.unwrap();
    assert_eq!(result.session.unwrap().id, owner);
    for remaining in [owner, sibling] {
        assert!(repo.get_session(remaining).unwrap().is_some());
    }
    for removed in [worker, child] {
        assert!(repo.get_session(removed).unwrap().is_none());
    }
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn delete_review_bound_to_document_and_time_preserves_only_current_undo_and_dialog() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let one = app.new_session().await.unwrap().session.id;
    let two = app.new_session().await.unwrap().session.id;
    let first = one.to_string();
    let second = two.to_string();
    let prepare = || app.prepare_session_delete(&first, request(&fixture, &[one], &[]), None);
    let token = prepare().await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(91)).await;
    tokio::time::resume();
    assert!(app.delete_reviewed_session(&first, token).await.is_err());
    let token = prepare().await.unwrap();
    app.disconnect_aside();
    assert!(app.delete_reviewed_session(&first, token).await.is_err());
    let token = prepare().await.unwrap();
    assert!(app.delete_reviewed_session(&second, token).await.is_err());
    assert!(app.delete_reviewed_session(&first, token).await.is_err());
    let old = prepare().await.unwrap();
    let undo = prepare().await.unwrap();
    assert!(app.delete_reviewed_session(&first, old).await.is_err());
    let other = || app.prepare_session_delete(&second, request(&fixture, &[two], &[]), Some(undo));
    let cancelled = other().await.unwrap();
    let next = other().await.unwrap();
    assert!(app
        .delete_reviewed_session(&second, cancelled)
        .await
        .is_err());
    assert_eq!(app.snapshot().await.unwrap().sessions.len(), 2);
    assert_eq!(
        app.delete_reviewed_session(&first, undo)
            .await
            .unwrap()
            .sessions
            .len(),
        1
    );
    assert!(app.delete_reviewed_session(&first, undo).await.is_err());
    assert!(app
        .delete_reviewed_session(&second, next)
        .await
        .unwrap()
        .sessions
        .is_empty());
    app.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_review_never_cancels_running_worker_or_its_owner_and_allows_unrelated_changes() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("worker result"),
        Duration::from_secs(6),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (app, _) = start_runtime(&fixture).await;
    let owner = app.new_session().await.unwrap().session.id;
    let other = create_history_session(&fixture, &workspace_key(&fixture.workspace), "Unrelated");
    let id = owner.to_string();
    let ticket = app
        .prepare_session_delete(&id, request(&fixture, &[owner], &[]), None)
        .await
        .unwrap();
    app.send_prompt_to_session_command(
        &id,
        "run a task",
        Some(crate::dto::CommandOverridesDto {
            agent: Some("general".to_owned()),
            model: None,
            subtask: true,
            title: Some("Worker".to_owned()),
        }),
    )
    .await
    .unwrap();
    let snap = app.snapshot().await.unwrap();
    let worker = snap
        .sessions
        .iter()
        .find(|s| s.parent_id == Some(owner))
        .unwrap()
        .id;
    let running = snap.running_session_ids;
    assert!(!running.is_empty());
    let error = app.delete_reviewed_session(&id, ticket).await.unwrap_err();
    assert!(error.contains("running"), "{error}");
    assert!(app
        .prepare_session_delete(&id, request(&fixture, &[owner, worker], &[]), None)
        .await
        .is_err());
    assert!(app
        .prepare_session_delete(
            &worker.to_string(),
            request(&fixture, &[worker], &[owner]),
            None
        )
        .await
        .is_err());
    let unrelated = other.to_string();
    let ticket = app
        .prepare_session_delete(&unrelated, request(&fixture, &[other], &[]), None)
        .await
        .unwrap();
    let after = app
        .delete_reviewed_session(&unrelated, ticket)
        .await
        .unwrap();
    assert_eq!(after.running_session_ids, running);
    assert!(after.sessions.iter().any(|row| row.id == owner));
    assert!(after.sessions.iter().any(|row| row.id == worker));
    app.shutdown().await;
    provider.shutdown().await;
}
