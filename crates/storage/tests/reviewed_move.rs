use opencode_core::{Message, MessagePart, Role, SnapshotRecord};
use opencode_storage::repository::{NewSession, SqliteRepository, StorageError};
use uuid::Uuid;

fn assistant(repo: &SqliteRepository, session_id: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    repo.append_message(&Message {
        id,
        session_id,
        role: Role::Assistant,
        parts: vec![MessagePart::Text { text: "ok".into() }],
        created_at: 123,
    })
    .unwrap();
    id
}

#[test]
fn silent_manual_directory_archive_and_effort_changes_invalidate_move_review() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let row = repo
        .create_session(&NewSession::new("source", "test"))
        .unwrap();
    let review = repo.review_session_move(row.id).unwrap();
    let stale = |review| {
        assert!(
            matches!(repo.move_session_if_current(&review,"destination"),Err(StorageError::SessionMoveChanged(id)) if id==row.id)
        );
        assert_eq!(repo.get_session(row.id).unwrap(), Some(row.clone()));
    };
    assert!(repo.set_manual_directory(row.id, "source", "src").unwrap());
    stale(review);
    let review = repo.review_session_move(row.id).unwrap();
    repo.set_session_effort(&row, "build", "test", None)
        .unwrap();
    stale(review);
    let review = repo.review_session_move(row.id).unwrap();
    repo.set_session_archived(row.id, true).unwrap();
    stale(review);
    let review = repo.review_session_move(row.id).unwrap();
    assert!(!review.is_independent());
    repo.set_session_archived(row.id, false).unwrap();
    stale(review);
    let review = repo.review_session_move(row.id).unwrap();
    assert!(review.is_independent());
    let moved = repo
        .move_session_if_current(&review, "destination")
        .unwrap();
    assert_eq!(repo.session_directory(row.id, "destination").unwrap(), None);
    assert_eq!(
        repo.session_effort(&moved.session, "build", "test")
            .unwrap(),
        None
    );
}

#[test]
fn earlier_directory_and_worker_snapshot_details_cannot_change_during_review() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("move.sqlite");
    let repo = SqliteRepository::open(&path).unwrap();
    let peer = rusqlite::Connection::open(&path).unwrap();
    let owner = repo
        .create_session(&NewSession::new("source", "test"))
        .unwrap();
    let child = repo
        .create_session(&NewSession::new("source", "test").with_parent_id(owner.id))
        .unwrap();
    let first = assistant(&repo, child.id);
    assert!(repo
        .set_session_directory(child.id, first, "source", "first")
        .unwrap());
    let last = assistant(&repo, child.id);
    assert!(repo
        .set_session_directory(child.id, last, "source", "last")
        .unwrap());
    repo.insert_snapshot(&SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: child.id,
        message_id: last,
        git_tree_oid: "tree".into(),
        files: vec!["src/main.rs".into()],
        created_at: 123,
    })
    .unwrap();
    let review = repo.review_session_move(owner.id).unwrap();
    assert_eq!(review.snapshot_count(), 1);
    assert_eq!(
        peer.execute(
            "UPDATE session_cwd SET directory='other' WHERE caller=?1",
            [first.to_string()]
        )
        .unwrap(),
        1
    );
    assert_eq!(
        repo.session_directory(child.id, "source")
            .unwrap()
            .as_deref(),
        Some("last")
    );
    assert!(matches!(
        repo.move_session_if_current(&review, "destination"),
        Err(StorageError::SessionMoveChanged(_))
    ));
    let review = repo.review_session_move(owner.id).unwrap();
    assert_eq!(
        peer.execute("UPDATE snapshots SET files_json='[]'", [])
            .unwrap(),
        1
    );
    assert!(matches!(
        repo.move_session_if_current(&review, "destination"),
        Err(StorageError::SessionMoveChanged(_))
    ));
    let review = repo.review_session_move(owner.id).unwrap();
    let requester = repo
        .create_session(&NewSession::new("source", "test"))
        .unwrap();
    let called = std::cell::Cell::new(false);
    assert!(matches!(
        repo.move_session_if_allowed(requester.id, &review, "destination", || {
            called.set(true);
            false
        }),
        Err(StorageError::SessionMoveChanged(_))
    ));
    assert!(called.get());
    assert_eq!(repo.review_session_move(owner.id).unwrap(), review);
    assert_eq!(repo.list_snapshots(child.id).unwrap().len(), 1);
    assert_eq!(
        repo.session_directory(child.id, "source")
            .unwrap()
            .as_deref(),
        Some("last")
    );
}

#[test]
fn reserved_worker_or_cross_project_descendant_is_not_an_idle_local_family() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let owner = repo
        .create_session(&NewSession::new("source", "test"))
        .unwrap();
    let caller = assistant(&repo, owner.id);
    let review = repo.review_session_move(owner.id).unwrap();
    assert!(review.is_independent());
    let lease = repo
        .claim_child_thread(owner.id, caller, "source", "audit", "explore", false)
        .unwrap();
    assert!(!repo.review_session_move(owner.id).unwrap().is_independent());
    assert!(matches!(
        repo.move_session_if_current(&review, "destination"),
        Err(StorageError::SessionMoveChanged(_))
    ));
    drop(lease);
    assert!(repo.review_session_move(owner.id).unwrap().is_independent());
    repo.create_session(&NewSession::new("other", "test").with_parent_id(owner.id))
        .unwrap();
    assert!(!repo.review_session_move(owner.id).unwrap().is_independent());
    assert!(matches!(
        repo.move_session_if_current(&review, "destination"),
        Err(StorageError::SessionMoveChanged(_))
    ));
}

#[test]
fn transaction_rechecks_requesting_chat_even_after_a_valid_family_review() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let root = repo
        .create_session(&NewSession::new("source", "test"))
        .unwrap();
    let caller = repo
        .create_session(&NewSession::new("source", "test"))
        .unwrap();
    let plan = repo
        .create_session(
            &NewSession::new("source", "test").with_mode(opencode_core::AgentMode::Plan),
        )
        .unwrap();
    let worker = repo
        .create_session(&NewSession::new("source", "test").with_parent_id(caller.id))
        .unwrap();
    let review = repo.review_session_move(root.id).unwrap();
    let refused = |id| {
        assert!(matches!(
            repo.move_session_if_allowed(id, &review, "destination", || panic!(
                "invalid requester"
            )),
            Err(StorageError::SessionMoveChanged(_))
        ));
        assert_eq!(repo.get_session(root.id).unwrap().unwrap(), root);
    };
    refused(root.id);
    refused(plan.id);
    refused(worker.id);
    repo.set_session_archived(caller.id, true).unwrap();
    refused(caller.id);
    repo.set_session_archived(caller.id, false).unwrap();
    repo.move_session_to_workspace(caller.id, "elsewhere")
        .unwrap();
    refused(caller.id);
}

#[test]
fn replaced_directory_rolls_back_an_otherwise_current_manual_move() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let row = repo
        .create_session(&NewSession::new("source", "test"))
        .unwrap();
    assert!(repo.set_manual_directory(row.id, "source", "src").unwrap());
    let review = repo.review_session_move(row.id).unwrap();
    let result = repo.move_session_if_current_and(&review, "new", || false);
    assert!(matches!(result, Err(StorageError::SessionMoveChanged(id)) if id==row.id));
    assert_eq!(review, repo.review_session_move(row.id).unwrap());
    let moved = repo
        .move_session_if_current_and(&review, "new", || true)
        .unwrap();
    assert!(moved.changed);
    assert_eq!(
        repo.get_session(row.id).unwrap().unwrap().workspace_path,
        "new"
    );
}
