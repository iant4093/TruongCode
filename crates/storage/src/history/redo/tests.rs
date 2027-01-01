use super::*;
use crate::repository::{NewSession, SqliteRepository};
use opencode_core::{Message, Role, SnapshotRecord};
use rusqlite::TransactionBehavior;
const ROOT: &str = "/work";

fn setup() -> (SqliteRepository, Uuid, Vec<Message>) {
    let repo = SqliteRepository::open_in_memory().unwrap();
    let id = repo
        .create_session(&NewSession::new(ROOT, "model"))
        .unwrap()
        .id;
    let transcript = vec![
        Message::text(id, Role::User, "earlier", 1),
        Message::text(id, Role::Assistant, "kept", 2),
        Message::text(id, Role::User, "change file", 3),
        Message::text(id, Role::Assistant, "done", 4),
    ];
    for m in &transcript {
        repo.append_message(m).unwrap();
    }
    (repo, id, transcript)
}

fn snapshot(repo: &SqliteRepository, id: Uuid, message: Uuid) -> SnapshotRecord {
    let snapshot = SnapshotRecord {
        id: Uuid::new_v4(),
        session_id: id,
        message_id: message,
        files: vec!["a.txt".into()],
        git_tree_oid: "1".repeat(40),
        created_at: 123,
    };
    repo.insert_snapshot(&snapshot).unwrap();
    snapshot
}

fn stage(repo: &SqliteRepository, id: Uuid, message: Uuid) -> Result<Recovery, HistoryError> {
    let owner = repo.get_session(id).unwrap().unwrap();
    let review = repo.review_rewind(&owner, message)?;
    let mut db = repo.lock().unwrap();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    let (_, receipt) = Recovery::stage(&tx, &review)?;
    tx.commit().unwrap();
    Ok(receipt)
}

fn restore(repo: &SqliteRepository, receipt: &Recovery) -> Result<(), HistoryError> {
    let mut db = repo.lock().unwrap();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    receipt.restore(&tx)?;
    tx.commit().unwrap();
    Ok(())
}

#[test]
fn exact_parts_orphan_order_output_cwd_manual_checkpoint_and_fork_markers_return_once() {
    let (repo, id, chat) = setup();
    let removed = chat[3].id;
    snapshot(&repo, id, removed);
    snapshot(&repo, id, chat[1].id);
    snapshot(&repo, id, Uuid::new_v4());
    let snapshots = repo.list_snapshots(id).unwrap();
    let key = repo
        .cache_output(ROOT, id, removed, "cached text")
        .unwrap()
        .unwrap();
    assert!(repo
        .set_session_directory(id, removed, ROOT, "generated")
        .unwrap());
    assert!(repo.set_manual_directory(id, ROOT, "manual").unwrap());
    let parts = || {
        repo.lock()
            .unwrap()
            .prepare("SELECT id FROM message_parts ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let original = parts();
    {
        let db = repo.lock().unwrap();
        db.execute(
            "INSERT INTO session_native_context VALUES(?1,?2,?3,?4,?5)",
            params![
                id.to_string(),
                Uuid::new_v4().to_string(),
                chat[1].id.to_string(),
                removed.to_string(),
                [12u8, 20].as_slice()
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO session_fork_copies VALUES(?1)",
            [removed.to_string()],
        )
        .unwrap();
    }
    let count = |table: &str| {
        repo.lock()
            .unwrap()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    let receipt = stage(&repo, id, removed).unwrap();
    assert_eq!(repo.load_messages(id).unwrap(), chat[..2]);
    assert_eq!(repo.list_snapshots(id).unwrap().len(), 1);
    for table in [
        "session_cwd",
        "session_native_context",
        "session_fork_copies",
    ] {
        assert_eq!(count(table), 0);
    }
    assert!(repo.cached_output(ROOT, id, key).unwrap().is_none());
    assert_eq!(
        repo.session_directory(id, ROOT).unwrap().as_deref(),
        Some("manual")
    );
    restore(&repo, &receipt).unwrap();
    assert_eq!(repo.load_messages(id).unwrap(), chat);
    assert_eq!(parts(), original);
    assert_eq!(repo.list_snapshots(id).unwrap(), snapshots);
    assert_eq!(
        repo.cached_output(ROOT, id, key).unwrap().as_deref(),
        Some("cached text")
    );
    assert_eq!(
        repo.session_directory(id, ROOT).unwrap().as_deref(),
        Some("manual")
    );
    for table in [
        "session_cwd",
        "session_native_context",
        "session_fork_copies",
    ] {
        assert_eq!(count(table), 1);
    }
    assert_eq!(
        repo.lock()
            .unwrap()
            .query_row("SELECT checkpoint FROM session_native_context", [], |r| r
                .get::<_, Vec<
                u8,
            >>(
                0
            ))
            .unwrap(),
        vec![12, 20]
    );
    assert!(restore(&repo, &receipt).is_err());
    assert!(repo.get_session(id).unwrap().unwrap().updated_at > receipt.after.updated_at);
}

#[test]
fn a_new_prompt_archive_rewrite_delete_or_snapshot_cannot_be_overwritten() {
    for case in 0..6 {
        let (repo, id, chat) = setup();
        let receipt = stage(&repo, id, chat[2].id).unwrap();
        match case {
            0 => {
                repo.append_message(&Message::text(id, Role::User, "new", 4))
                    .unwrap();
            }
            1 => {
                repo.set_session_archived(id, true).unwrap();
                repo.set_session_archived(id, false).unwrap();
            }
            2 => {
                repo.lock()
                    .unwrap()
                    .execute("UPDATE message_parts SET payload_json=payload_json", [])
                    .unwrap();
            }
            3 => {
                repo.delete_session(id).unwrap();
            }
            4 => {
                snapshot(&repo, id, chat[1].id);
            }
            _ => {
                repo.set_manual_directory(id, ROOT, "elsewhere").unwrap();
            }
        }
        let before = repo.get_session(id).unwrap();
        let rows = repo.load_messages(id).ok();
        assert!(restore(&repo, &receipt).is_err(), "case {case}");
        assert_eq!(repo.get_session(id).unwrap(), before);
        assert_eq!(repo.load_messages(id).ok(), rows);
    }
}

#[test]
fn worker_links_return_only_while_the_exact_child_is_idle_and_unchanged() {
    for changed in [false, true] {
        let (repo, id, chat) = setup();
        let c = repo
            .create_session(&NewSession::new(ROOT, "model").with_parent_id(id))
            .unwrap();
        let answer = Message::text(c.id, Role::Assistant, "answer", 4);
        repo.append_message(&answer).unwrap();
        let snap = snapshot(&repo, id, chat[3].id);
        {
            let db = repo.lock().unwrap();
            crate::worker_edits::link(&db, &snap, c.id).unwrap();
            db.execute("INSERT INTO child_threads(parent,label,agent,workspace,caller,child,answer,lease,updated_at)
                VALUES(?1,'named','general',?2,?3,?4,?5,'active',0)",
                params![id.to_string(),ROOT,chat[3].id.to_string(),c.id.to_string(),answer.id.to_string()]).unwrap();
        }
        assert!(stage(&repo, id, chat[2].id).is_err());
        assert_eq!(repo.load_messages(id).unwrap(), chat);
        repo.lock()
            .unwrap()
            .execute("UPDATE child_threads SET lease=NULL", [])
            .unwrap();
        let receipt = stage(&repo, id, chat[2].id).unwrap();
        if changed {
            repo.append_message(&Message::text(c.id, Role::Assistant, "other", 5))
                .unwrap();
        }
        assert_eq!(restore(&repo, &receipt).is_err(), changed);
        for table in ["worker_edits", "child_threads"] {
            let count: i64 = repo
                .lock()
                .unwrap()
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, i64::from(!changed));
        }
    }
}

#[test]
fn oversize_or_unrelated_sidecars_refuse_undo_before_any_history_is_removed() {
    let (repo, id, chat) = setup();
    let key = repo
        .cache_output(ROOT, id, chat[3].id, "text")
        .unwrap()
        .unwrap();
    repo.lock()
        .unwrap()
        .execute(
            "UPDATE tool_output_cache SET workspace='/unrelated' WHERE id=?1",
            [key.to_string()],
        )
        .unwrap();
    assert!(stage(&repo, id, chat[3].id).is_err());
    assert_eq!(repo.load_messages(id).unwrap(), chat);
    repo.lock()
        .unwrap()
        .execute("UPDATE tool_output_cache SET body=zeroblob(67108865)", [])
        .unwrap();
    assert!(matches!(
        stage(&repo, id, chat[2].id),
        Err(HistoryError::UndoTooLarge)
    ));
    assert_eq!(repo.load_messages(id).unwrap(), chat);
}

#[test]
fn redo_reinstates_the_original_progress_once_without_overwriting_a_new_goal() {
    use crate::repository::SessionGoal;
    for replace in [false, true] {
        let (repo, id, _) = setup();
        let owner = repo.get_session(id).unwrap().unwrap();
        let initial = SessionGoal {
            revision: Uuid::new_v4(),
            objective: "Deliver report".into(),
            rounds: 2,
            stalls: 1,
            complete: false,
            reason: "private reason".into(),
        };
        let kickoff = Message::text(id, Role::User, &initial.objective, 80);
        let review = repo.review_prompt(&owner).unwrap().unwrap();
        assert!(repo
            .append_goal_prompt(&owner, review, None, &initial, &kickoff)
            .unwrap());
        let receipt = stage(&repo, id, kickoff.id).unwrap();
        assert_eq!(repo.session_goal(&owner).unwrap(), None);
        let next = SessionGoal {
            revision: Uuid::new_v4(),
            objective: "New goal".into(),
            ..initial.clone()
        };
        if replace {
            assert!(repo
                .compare_exchange_goal(&owner, None, Some(&next))
                .unwrap());
        }
        restore(&repo, &receipt).unwrap();
        assert_eq!(repo.load_messages(id).unwrap().last(), Some(&kickoff));
        let current = repo.session_goal(&owner).unwrap().unwrap();
        if replace {
            assert_eq!(current, next);
        } else {
            assert_eq!(current.rounds, initial.rounds);
            assert_eq!(current.stalls, initial.stalls);
            assert_eq!(current.objective, initial.objective);
            assert!(!current.complete);
            assert_ne!(current.revision, initial.revision);
            assert_ne!(current.reason, initial.reason);
            assert!(!repo
                .compare_exchange_goal(&owner, Some(initial.revision), None)
                .unwrap());
            stage(&repo, id, kickoff.id).unwrap();
            assert_eq!(repo.session_goal(&owner).unwrap(), None);
        }
    }
}
