use super::*;
use std::sync::Barrier;

const ROOT: &str = "/work/check";
fn create(repo: &SqliteRepository, parent_id: Option<Uuid>) -> SessionRecord {
    let mut input = NewSession::new(ROOT, "sample");
    input.parent_id = parent_id;
    repo.create_session(&input).unwrap()
}

#[test]
fn session_delete_rejects_foreign_edges_both_directions_and_cycles() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let root = create(&repo, None);
    let child = create(&repo, Some(root.id));
    let foreign = repo
        .create_session(&NewSession::new("/elsewhere", "sample").with_parent_id(child.id))
        .unwrap();
    let nested = create(&repo, Some(foreign.id));
    for selected in [root.id, child.id, foreign.id, nested.id] {
        assert!(matches!(repo.review_session_delete(selected,ROOT),
            Err(StorageError::SessionDeleteChanged(id)) if id==selected));
    }
    assert_eq!(repo.list_sessions().unwrap().len(), 4);
    let a = create(&repo, None);
    let b = create(&repo, Some(a.id));
    repo.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET parent_id=?1 WHERE id=?2",
            (b.id.to_string(), a.id.to_string()),
        )
        .unwrap();
    assert!(matches!(
        repo.review_session_delete(a.id, ROOT),
        Err(StorageError::SessionDeleteChanged(_))
    ));
}

#[test]
fn session_delete_rechecks_edges_after_a_concurrent_reparent_even_with_the_same_ids() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("workspace.db");
    let repo = SqliteRepository::open(&file).unwrap();
    let other = SqliteRepository::open(&file).unwrap();
    let root = create(&repo, None);
    let a = create(&repo, Some(root.id));
    let b = create(&repo, Some(root.id));
    let grandchild = create(&repo, Some(a.id));
    let scope = repo.review_session_delete(root.id, ROOT).unwrap();
    let reader = repo.clone();
    let mut db = other.lock().unwrap();
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    tx.execute(
        "UPDATE sessions SET parent_id=?1 WHERE id=?2",
        (b.id.to_string(), grandchild.id.to_string()),
    )
    .unwrap();
    let gate = Arc::new(Barrier::new(2));
    let ready = Arc::clone(&gate);
    let delete = std::thread::spawn(move || {
        ready.wait();
        reader.delete_session_if_current(
            &scope,
            Some(DeleteReplacement::New(&NewSession::new(ROOT, "fresh"))),
        )
    });
    gate.wait();
    tx.commit().unwrap();
    assert!(matches!(
        delete.join().unwrap(),
        Err(StorageError::SessionDeleteChanged(_))
    ));
    assert_eq!(repo.list_sessions().unwrap().len(), 4);
    assert_eq!(
        repo.get_session(grandchild.id).unwrap().unwrap().parent_id,
        Some(b.id)
    );
}

#[test]
fn session_delete_rejects_added_moved_renamed_and_recreated_rows() {
    for change in ["add", "move", "rename", "recreate", "parent"] {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let root = create(&repo, None);
        let worker = create(&repo, Some(root.id));
        let child = create(&repo, Some(worker.id));
        let scope = repo.review_session_delete(worker.id, ROOT).unwrap();
        match change {
            "add" => {
                create(&repo, Some(child.id));
            }
            "move" => {
                repo.lock()
                    .unwrap()
                    .execute(
                        "UPDATE sessions SET workspace_path='/work/new' WHERE id=?1",
                        [child.id.to_string()],
                    )
                    .unwrap();
            }
            "rename" => {
                repo.lock()
                    .unwrap()
                    .execute(
                        "UPDATE sessions SET title='another worker' WHERE id=?1",
                        [child.id.to_string()],
                    )
                    .unwrap();
            }
            "recreate" => {
                repo.lock()
                    .unwrap()
                    .execute(
                        "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                        [child.id.to_string()],
                    )
                    .unwrap();
            }
            _ => {
                repo.lock()
                    .unwrap()
                    .execute(
                        "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                        [root.id.to_string()],
                    )
                    .unwrap();
            }
        }
        let before = repo.list_sessions().unwrap();
        assert!(
            repo.delete_session_if_current(&scope, None).is_err(),
            "{change}"
        );
        assert_eq!(repo.list_sessions().unwrap(), before);
    }
}

#[test]
fn session_delete_protects_reserved_workers_and_their_parent_but_not_siblings() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let parent = create(&repo, None);
    let child = create(&repo, Some(parent.id));
    let sibling = create(&repo, Some(parent.id));
    let caller = Message::text(parent.id, Role::Assistant, "review", 1);
    repo.append_message(&caller).unwrap();
    let review = repo.review_session_delete(child.id, ROOT).unwrap();
    repo.lock()
        .unwrap()
        .execute(
            "INSERT INTO child_threads
      (parent,label,agent,workspace,caller,child,lease,updated_at)
      VALUES (?1,'named','build',?2,?3,?4,?5,?6)",
            params![
                parent.id.to_string(),
                ROOT,
                caller.id.to_string(),
                child.id.to_string(),
                Uuid::new_v4().to_string(),
                now_millis()
            ],
        )
        .unwrap();
    assert!(matches!(
        repo.delete_session_if_current(&review, None),
        Err(StorageError::SessionDeleteBusy(_))
    ));
    assert!(matches!(
        repo.review_session_delete(parent.id, ROOT),
        Err(StorageError::SessionDeleteBusy(_))
    ));
    let allowed = repo.review_session_delete(sibling.id, ROOT).unwrap();
    repo.delete_session_if_current(&allowed, None).unwrap();
    assert!(repo.get_session(sibling.id).unwrap().is_none());
    repo.lock()
        .unwrap()
        .execute("UPDATE child_threads SET updated_at=0", [])
        .unwrap();
    let expired = repo.review_session_delete(child.id, ROOT).unwrap();
    repo.delete_session_if_current(&expired, None).unwrap();
    assert_eq!(repo.list_sessions().unwrap(), [parent]);
}

#[test]
fn session_delete_validates_the_exact_surviving_fallback_and_creates_a_new_one_atomically() {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let root = create(&repo, None);
    let child = create(&repo, Some(root.id));
    let scope = repo.review_session_delete(root.id, ROOT).unwrap();
    let fallback = create(&repo, None);
    let mut stale = fallback.clone();
    stale.created_at += 1;
    for row in [&root, &child, &stale] {
        assert!(repo
            .delete_session_if_current(&scope, Some(DeleteReplacement::Existing(row)))
            .is_err());
    }
    assert_eq!(repo.list_sessions().unwrap().len(), 3);
    assert_eq!(
        repo.delete_session_if_current(&scope, Some(DeleteReplacement::Existing(&fallback)))
            .unwrap(),
        Some(fallback.clone())
    );
    let scope = repo.review_session_delete(fallback.id, ROOT).unwrap();
    let replacement = repo
        .delete_session_if_current(
            &scope,
            Some(DeleteReplacement::New(&NewSession::new(ROOT, "fresh"))),
        )
        .unwrap()
        .unwrap();
    assert_eq!(replacement.model_id, "fresh");
    assert_eq!(repo.list_sessions().unwrap(), [replacement]);
}

#[test]
fn session_delete_detects_new_and_rewritten_history_without_timestamp_changes() {
    use opencode_core::{Message, Role};
    let repo = SqliteRepository::open_in_memory().unwrap();
    let root = create(&repo, None);
    let child = create(&repo, Some(root.id));
    let initial = repo.review_session_delete(root.id, ROOT).unwrap();
    let message = Message::text(child.id, Role::User, "late addition", 13);
    repo.append_message(&message).unwrap();
    assert!(matches!(
        repo.delete_session_if_current(&initial, None),
        Err(StorageError::SessionDeleteChanged(_))
    ));
    let next = repo.review_session_delete(root.id, ROOT).unwrap();
    assert!(initial.sessions().eq(next.sessions()));
    let mut rewritten = Message::text(child.id, Role::User, "different content", 13);
    rewritten.id = message.id;
    repo.upsert_message(&rewritten).unwrap();
    let latest = repo.review_session_delete(root.id, ROOT).unwrap();
    assert!(next.sessions().eq(latest.sessions()));
    assert_ne!(next, latest);
    assert!(matches!(
        repo.delete_session_if_current(&next, None),
        Err(StorageError::SessionDeleteChanged(_))
    ));
    assert_eq!(repo.list_sessions().unwrap().len(), 2);
}
