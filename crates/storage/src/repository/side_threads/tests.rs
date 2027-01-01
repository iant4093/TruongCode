use super::*;
use crate::repository::NewSession;
use rusqlite::OpenFlags;

const TEXT: &[(&str, &str)] = &[("What is λ?\n\t2", "One **pair**."), ("Another?", "Yes.")];

fn setup(db: &SqliteRepository) -> SessionRecord {
    db.create_session(&NewSession::new("/work", "test"))
        .unwrap()
}

#[test]
fn saved_questions_are_private_to_the_parent_survive_reopen_and_stop_automatic_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.db");
    let db = SqliteRepository::open(&path).unwrap();
    let row = setup(&db);
    let candidates = db.empty_session_candidates().unwrap();
    assert_eq!(candidates, [(row.id, row.title.clone())]);
    let key = db.save_side_thread(&row, None, TEXT).unwrap();
    assert!(db.empty_session_candidates().unwrap().is_empty());
    assert!(!db.prune_empty_session(row.id, &row.title).unwrap());
    assert!(db.load_messages(row.id).unwrap().is_empty());
    assert_eq!(db.list_sessions().unwrap(), std::slice::from_ref(&row));
    drop(db);
    let db = SqliteRepository::open(&path).unwrap();
    let summaries = db.side_threads(&row).unwrap();
    assert_eq!(summaries.len(), 1);
    let first = &summaries[0];
    assert_eq!(first.key, key);
    assert_eq!(first.count, 2);
    assert_eq!(first.first_question.as_ref().unwrap().as_str(), TEXT[0].0);
    assert!(first.updated_at >= row.created_at);
    let pairs = db.open_side_thread(&row, key).unwrap();
    let text: Vec<_> = pairs
        .iter()
        .map(|(q, a)| (q.as_str(), a.as_str()))
        .collect();
    assert_eq!(text, TEXT);
    db.delete_side_thread(&row, key).unwrap();
    assert!(db.side_threads(&row).unwrap().is_empty());
    assert!(db.prune_empty_session(row.id, &row.title).unwrap());
    let db = db.lock().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM session_side_exchanges", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn revisions_reject_stale_actions_across_clients_and_bind_parent_move_and_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.db");
    let db = SqliteRepository::open(&path).unwrap();
    let other = SqliteRepository::open(&path).unwrap();
    let row = setup(&db);
    let old = db.save_side_thread(&row, None, TEXT).unwrap();
    let movement = db.review_session_move(row.id).unwrap();
    let deletion = db.review_session_delete(row.id, "/work").unwrap();
    let new = other.save_side_thread(&row, Some(old), TEXT).unwrap();
    assert_eq!(old.id, new.id);
    assert_ne!(old.revision, new.revision);
    assert!(db.delete_session_if_current(&deletion, None).is_err());
    assert!(db.move_session_if_current(&movement, "/b").is_err());
    assert!(db.open_side_thread(&row, old).is_err());
    assert!(db.delete_side_thread(&row, old).is_err());
    assert!(db.save_side_thread(&row, Some(old), TEXT).is_err());
    let last = db.save_side_thread(&row, Some(new), &TEXT[..1]).unwrap();
    assert_eq!(db.open_side_thread(&row, last).unwrap().len(), 1);
    db.move_session_to_workspace(row.id, "/b").unwrap();
    assert!(db.side_threads(&row).is_err());
    assert!(db.open_side_thread(&row, last).is_err());
    let moved = db.get_session(row.id).unwrap().unwrap();
    assert_eq!(db.open_side_thread(&moved, last).unwrap().len(), 1);
    assert!(db.delete_session(row.id).unwrap());
    for table in ["session_side_threads", "session_side_exchanges"] {
        assert_eq!(
            db.lock()
                .unwrap()
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn no_cross_parent_child_archive_or_changed_model_actions() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let row = setup(&db);
    let other = setup(&db);
    let child = db
        .create_session(&NewSession::new("/work", "test").with_parent_id(row.id))
        .unwrap();
    let key = db.save_side_thread(&row, None, TEXT).unwrap();
    assert!(db.side_threads(&other).unwrap().is_empty());
    assert!(db.open_side_thread(&other, key).is_err());
    assert!(db.delete_side_thread(&other, key).is_err());
    assert!(db.save_side_thread(&other, Some(key), TEXT).is_err());
    let mut newer = row.clone();
    newer.created_at += 1;
    let mut model = row.clone();
    model.model_id = "different".into();
    let mut foreign = row.clone();
    foreign.workspace_path = "/different".into();
    for invalid in [child, newer, model, foreign] {
        assert!(db.side_threads(&invalid).is_err());
        assert!(db.open_side_thread(&invalid, key).is_err());
        assert!(db.save_side_thread(&invalid, None, TEXT).is_err());
        assert!(db.delete_side_thread(&invalid, key).is_err());
    }
    db.set_session_archived(row.id, true).unwrap();
    assert!(db.side_threads(&row).is_err());
    assert!(db.open_side_thread(&row, key).is_err());
    assert!(db.save_side_thread(&row, Some(key), TEXT).is_err());
    assert!(db.delete_side_thread(&row, key).is_err());
    db.set_session_archived(row.id, false).unwrap();
    assert_eq!(db.open_side_thread(&row, key).unwrap().len(), 2);
}

#[test]
fn save_limits_never_evict_or_split_text_and_invalid_content_is_removable() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let row = setup(&db);
    let q = "a".repeat(MAX_QUESTION);
    let a = "é".repeat(MAX_ANSWER / 2);
    let pairs = [(q.as_str(), a.as_str()); MAX_EXCHANGES];
    let first = db.save_side_thread(&row, None, &pairs).unwrap();
    assert_eq!(
        db.open_side_thread(&row, first).unwrap().len(),
        MAX_EXCHANGES
    );
    for (bad_q, bad_a) in [
        ("", "ok"),
        ("x", " \t"),
        ("x", "a\u{202e}b"),
        ("hidden\x1b", "ok"),
        (&format!("{q}Q"), "ok"),
        ("x", &format!("{a}A")),
    ] {
        assert!(db
            .save_side_thread(&row, Some(first), &[(bad_q, bad_a)])
            .is_err());
    }
    assert!(db.save_side_thread(&row, Some(first), &[]).is_err());
    assert!(db
        .save_side_thread(&row, Some(first), &[("x", "y"); MAX_EXCHANGES + 1])
        .is_err());
    for _ in 1..MAX_THREADS {
        db.save_side_thread(&row, None, TEXT).unwrap();
    }
    assert!(matches!(
        db.save_side_thread(&row, None, TEXT),
        Err(StorageError::SideThreadLimit)
    ));
    let next = db.save_side_thread(&row, Some(first), TEXT).unwrap();
    assert_eq!(db.side_threads(&row).unwrap().len(), MAX_THREADS);
    db.lock()
        .unwrap()
        .execute(
            "UPDATE session_side_exchanges SET question=?1 WHERE thread_id=?2 AND seq=0",
            params!["\x00private", next.id.to_string()],
        )
        .unwrap();
    let broken = db
        .side_threads(&row)
        .unwrap()
        .into_iter()
        .find(|s| s.key == next)
        .unwrap();
    assert!(broken.first_question.is_none());
    let error = db.open_side_thread(&row, next).unwrap_err();
    assert!(!error.to_string().contains("private"));
    db.delete_side_thread(&row, next).unwrap();
    assert_eq!(db.side_threads(&row).unwrap().len(), MAX_THREADS - 1);
}

#[test]
fn legacy_read_only_store_has_an_empty_list_without_schema_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("history.db");
    let db = SqliteRepository::open(&path).unwrap();
    let row = setup(&db);
    db.lock()
        .unwrap()
        .execute_batch("DROP TABLE session_side_exchanges;DROP TABLE session_side_threads;")
        .unwrap();
    drop(db);
    let db = SqliteRepository::from_connection(
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(),
    )
    .unwrap();
    assert!(db.side_threads(&row).unwrap().is_empty());
    assert_eq!(
        db.empty_session_candidates().unwrap(),
        [(row.id, row.title.clone())]
    );
    assert!(!db
        .lock()
        .unwrap()
        .table_exists(None, "session_side_threads")
        .unwrap());
}
