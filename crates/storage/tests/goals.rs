use std::{sync::Barrier, thread};

use opencode_core::{AgentMode, Message, MessagePart, Role};
use opencode_storage::repository::{
    NewSession, SessionGoal, SessionRecord, SqliteRepository, StorageError,
};
use rusqlite::{Connection, OpenFlags};
use uuid::Uuid;

fn chat(db: &SqliteRepository) -> SessionRecord {
    db.create_session(&NewSession::new("/project", "base").with_title("Test"))
        .unwrap()
}

fn goal() -> SessionGoal {
    SessionGoal {
        revision: Uuid::new_v4(),
        objective: "private objective".into(),
        rounds: 0,
        stalls: 0,
        complete: false,
        reason: "private reason".into(),
    }
}

fn save(db: &SqliteRepository, owner: &SessionRecord) -> SessionGoal {
    let first = goal();
    assert!(db.compare_exchange_goal(owner, None, Some(&first)).unwrap());
    first
}

#[test]
fn save_update_reopen_clear_and_cascade_preserve_local_identity_and_recency() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("goals.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = chat(&db);
    assert_eq!(db.session_goal(&owner).unwrap(), None);
    assert!(db.compare_exchange_goal(&owner, None, None).unwrap());
    let first = save(&db, &owner);
    let second = SessionGoal {
        rounds: 4,
        stalls: 1,
        complete: true,
        reason: "done".into(),
        ..goal()
    };
    assert!(!db
        .compare_exchange_goal(&owner, None, Some(&second))
        .unwrap());
    assert!(db
        .compare_exchange_goal(&owner, Some(first.revision), Some(&second))
        .unwrap());
    assert!(!db
        .compare_exchange_goal(&owner, Some(first.revision), None)
        .unwrap());
    assert_eq!(db.get_session(owner.id).unwrap().as_ref(), Some(&owner));
    drop(db);

    let db = SqliteRepository::open(&path).unwrap();
    assert_eq!(db.session_goal(&owner).unwrap().as_ref(), Some(&second));
    let raw = Connection::open(&path).unwrap();
    let names = raw.prepare("SELECT * FROM session_goals").unwrap();
    assert_eq!(
        names.column_names().collect::<Vec<_>>(),
        [
            "session_id",
            "revision",
            "objective",
            "rounds",
            "stalls",
            "complete",
            "reason"
        ]
    );
    assert!(db
        .compare_exchange_goal(&owner, Some(second.revision), None)
        .unwrap());
    assert_eq!(db.session_goal(&owner).unwrap(), None);
    let latest = save(&db, &owner);
    assert!(!db
        .compare_exchange_goal(&owner, Some(second.revision), Some(&first))
        .unwrap());
    assert_eq!(db.session_goal(&owner).unwrap(), Some(latest));
    db.delete_session(owner.id).unwrap();
    assert_eq!(
        raw.query_row("SELECT COUNT(*) FROM session_goals", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(db.session_goal(&owner).unwrap(), None);
    assert!(!db
        .compare_exchange_goal(&owner, None, Some(&first))
        .unwrap());
}

#[test]
fn exact_primary_and_workspace_required_even_if_a_worker_claims_to_be_primary() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let owner = chat(&db);
    let first = save(&db, &owner);
    let worker = db
        .create_session(&NewSession::new("/project", "base").with_parent_id(owner.id))
        .unwrap();
    let blank = db.create_session(&NewSession::new("  ", "base")).unwrap();
    for stale in [
        SessionRecord {
            workspace_path: "/Project".into(),
            ..owner.clone()
        },
        SessionRecord {
            workspace_path: "/project/".into(),
            ..owner.clone()
        },
        SessionRecord {
            created_at: owner.created_at + 1,
            ..owner.clone()
        },
        SessionRecord {
            parent_id: Some(worker.id),
            ..owner.clone()
        },
        SessionRecord {
            id: Uuid::new_v4(),
            ..owner.clone()
        },
        SessionRecord {
            parent_id: None,
            ..worker.clone()
        },
        worker,
        blank,
    ] {
        assert_eq!(db.session_goal(&stale).unwrap(), None);
        assert!(!db
            .compare_exchange_goal(&stale, None, Some(&goal()))
            .unwrap());
        assert!(!db
            .compare_exchange_goal(&stale, Some(first.revision), None)
            .unwrap());
    }
    assert_eq!(db.session_goal(&owner).unwrap(), Some(first));
}

#[test]
fn renaming_keeps_progress_but_a_model_or_mode_change_requires_a_fresh_writer() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let owner = chat(&db);
    let first = save(&db, &owner);
    let renamed = db.update_session_title(owner.id, "new name").unwrap();
    assert_eq!(
        db.session_goal_snapshot(owner.id).unwrap(),
        Some((renamed.clone(), Some(first.clone())))
    );
    assert_eq!(db.session_goal_snapshot(Uuid::new_v4()).unwrap(), None);
    let next = goal();
    assert!(db
        .compare_exchange_goal(&owner, Some(first.revision), Some(&next))
        .unwrap());
    assert_eq!(db.get_session(owner.id).unwrap().as_ref(), Some(&renamed));
    let planned = db.update_session_mode(owner.id, AgentMode::Plan).unwrap();
    assert_eq!(db.session_goal(&renamed).unwrap().as_ref(), Some(&next));
    assert!(!db
        .compare_exchange_goal(&renamed, Some(next.revision), None)
        .unwrap());
    let changed = db.update_session_model(owner.id, "new model").unwrap();
    assert_eq!(db.session_goal(&planned).unwrap().as_ref(), Some(&next));
    assert!(!db
        .compare_exchange_goal(&planned, Some(next.revision), Some(&goal()))
        .unwrap());
    assert!(db
        .compare_exchange_goal(&changed, Some(next.revision), None)
        .unwrap());
    assert!(!db
        .compare_exchange_goal(&planned, None, Some(&goal()))
        .unwrap());
}

#[test]
fn concurrent_connections_cannot_both_commit_progress_for_the_same_revision() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("concurrent.db");
    let db = SqliteRepository::open(&path).unwrap();
    let peer = SqliteRepository::open(&path).unwrap();
    let owner = chat(&db);
    let first = save(&db, &owner);
    let gate = Barrier::new(2);
    let writer = |db: &SqliteRepository| {
        let next = goal();
        gate.wait();
        db.compare_exchange_goal(&owner, Some(first.revision), Some(&next))
            .unwrap()
            .then_some(next)
    };
    let winner = thread::scope(|s| {
        let left = s.spawn(|| writer(&db));
        let right = writer(&peer);
        left.join().unwrap().xor(right).expect("exactly one writer")
    });
    assert_eq!(db.session_goal(&owner).unwrap().as_ref(), Some(&winner));
    assert_eq!(peer.session_goal(&owner).unwrap(), Some(winner));
}

#[test]
fn progress_invalidates_move_review_and_only_a_committed_relocation_clears_it() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let owner = chat(&db);
    let empty = db.review_session_move(owner.id).unwrap();
    let first = save(&db, &owner);
    assert!(matches!(
        db.move_session_if_current(&empty, "/target"),
        Err(StorageError::SessionMoveChanged(_))
    ));
    let old = db.review_session_move(owner.id).unwrap();
    let next = goal();
    assert!(db
        .compare_exchange_goal(&owner, Some(first.revision), Some(&next))
        .unwrap());
    assert!(matches!(
        db.move_session_if_current(&old, "/target"),
        Err(StorageError::SessionMoveChanged(_))
    ));
    let review = db.review_session_move(owner.id).unwrap();
    assert!(
        !db.move_session_if_current(&review, "/project")
            .unwrap()
            .changed
    );
    assert!(matches!(
        db.move_session_if_current_and(&review, "/target", || false),
        Err(StorageError::SessionMoveChanged(_))
    ));
    assert_eq!(db.get_session(owner.id).unwrap().as_ref(), Some(&owner));
    assert_eq!(db.session_goal(&owner).unwrap(), Some(next));
    let moved = db
        .move_session_if_current(&review, "/target")
        .unwrap()
        .session;
    assert_eq!(db.session_goal(&moved).unwrap(), None);
    assert!(!db
        .compare_exchange_goal(&owner, None, Some(&goal()))
        .unwrap());
    save(&db, &moved);
    let back = db
        .move_session_to_workspace(owner.id, "/project")
        .unwrap()
        .session;
    assert_eq!(db.session_goal(&back).unwrap(), None);
}

#[test]
fn a_failed_reset_aborts_the_entire_move() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("failure.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = chat(&db);
    let first = save(&db, &owner);
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER refuse_delete BEFORE DELETE ON session_goals
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(db.move_session_to_workspace(owner.id, "/target").is_err());
    assert_eq!(db.get_session(owner.id).unwrap().as_ref(), Some(&owner));
    assert_eq!(db.session_goal(&owner).unwrap(), Some(first));
}

#[test]
fn forks_and_imported_transcripts_get_no_objective_or_execution_state() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let initial = chat(&db);
    db.append_message(&Message::text(
        initial.id,
        Role::User,
        r#"{"objective":"untrusted","running":true}"#,
        10,
    ))
    .unwrap();
    let owner = db.get_session(initial.id).unwrap().unwrap();
    let first = save(&db, &owner);
    let copied = db.fork_session_copy(&owner, "copy", None, false).unwrap();
    let run = db
        .fork_session_for_run(&owner, NewSession::new("/project", "base"), None, None)
        .unwrap();
    // Transfers rebuild the transcript in a fresh session, independent of
    // message text or a matching title, workspace and model.
    let imported = chat(&db);
    for mut message in db.load_messages(owner.id).unwrap() {
        message.id = Uuid::new_v4();
        message.session_id = imported.id;
        db.append_message(&message).unwrap();
    }
    for other in [copied.session, run.session, imported] {
        assert_eq!(db.session_goal(&other).unwrap(), None);
        assert!(!db.load_messages(other.id).unwrap().is_empty());
    }
    assert_eq!(db.session_goal(&owner).unwrap(), Some(first));
}

#[test]
fn validation_counts_unicode_scalars_rejects_controls_and_redacts_private_fields() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let owner = chat(&db);
    let first = SessionGoal {
        objective: format!("{}\t\r\n", "😄".repeat(3997)),
        reason: "😄".repeat(512),
        rounds: 50,
        stalls: 3,
        ..goal()
    };
    assert!(db
        .compare_exchange_goal(&owner, None, Some(&first))
        .unwrap());
    for candidate in [
        SessionGoal {
            revision: Uuid::nil(),
            ..goal()
        },
        SessionGoal {
            revision: first.revision,
            ..goal()
        },
        SessionGoal {
            objective: " \n\t　\r".into(),
            ..goal()
        },
        SessionGoal {
            objective: "😄".repeat(4001),
            ..goal()
        },
        SessionGoal {
            objective: "private objective\0".into(),
            ..goal()
        },
        SessionGoal {
            objective: "private objective\u{85}".into(),
            ..goal()
        },
        SessionGoal {
            reason: "😄".repeat(513),
            ..goal()
        },
        SessionGoal {
            reason: "private reason\u{1b}".into(),
            ..goal()
        },
        SessionGoal {
            reason: "private reason\u{7f}".into(),
            ..goal()
        },
        SessionGoal {
            rounds: 51,
            ..goal()
        },
        SessionGoal {
            stalls: 4,
            ..goal()
        },
    ] {
        let error = db
            .compare_exchange_goal(&owner, Some(first.revision), Some(&candidate))
            .unwrap_err();
        let rendered = format!("{candidate:?} {error} {error:?}");
        assert!(!rendered.contains("private"));
        assert!(!rendered.contains("😄"));
        assert_eq!(db.session_goal(&owner).unwrap().as_ref(), Some(&first));
    }
}

#[test]
fn legacy_read_only_open_handles_a_live_upgrade_and_rejects_corrupt_rows_safely() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = chat(&db);
    drop(db);
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch("DROP TRIGGER forget_session_goal_on_change; DROP TABLE session_goals;")
        .unwrap();
    let reader = SqliteRepository::from_connection(
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(),
    )
    .unwrap();
    assert_eq!(reader.session_goal(&owner).unwrap(), None);
    assert_eq!(
        reader.session_goal_snapshot(owner.id).unwrap(),
        Some((owner.clone(), None))
    );
    assert!(!raw.table_exists(None, "session_goals").unwrap());
    let writer = SqliteRepository::open(&path).unwrap();
    let first = save(&writer, &owner);
    assert_eq!(
        reader.session_goal_snapshot(owner.id).unwrap(),
        Some((owner.clone(), Some(first.clone())))
    );
    assert_eq!(reader.session_goal(&owner).unwrap().as_ref(), Some(&first));
    assert!(reader
        .compare_exchange_goal(&owner, Some(first.revision), None)
        .is_err());
    for sql in [
        "UPDATE session_goals SET reason='private' || char(27)",
        "UPDATE session_goals SET revision='private'",
    ] {
        raw.execute_batch(sql).unwrap();
        let error = reader.session_goal(&owner).unwrap_err();
        assert!(!format!("{error} {error:?}").contains("private"));
    }
}

fn prompt(owner: &SessionRecord, goal: &SessionGoal) -> Message {
    Message::text(owner.id, Role::User, &goal.objective, 22)
}

#[test]
fn reviewed_goal_accepts_only_the_exact_objective_and_consumes_the_prompt_once() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let owner = chat(&db);
    let first = SessionGoal {
        objective: "  Private goal\n字幕 🚀".into(),
        ..goal()
    };
    let stamp = db.review_empty_prompt(&owner).unwrap().unwrap();
    let exact = prompt(&owner, &first);
    let mut extra = exact.clone();
    extra.parts.push(MessagePart::reasoning("private", None));
    for invalid in [
        Message::text(owner.id, Role::User, first.objective.trim(), 22),
        Message::text(owner.id, Role::Assistant, &first.objective, 22),
        prompt(&chat(&db), &first),
        extra,
    ] {
        assert!(!db
            .append_goal_prompt(&owner, stamp, None, &first, &invalid)
            .unwrap());
        assert!(db.chat_window_review_matches(owner.id, stamp).unwrap());
        assert!(db.load_messages(owner.id).unwrap().is_empty());
        assert_eq!(db.session_goal(&owner).unwrap(), None);
    }
    assert!(db
        .append_goal_prompt(&owner, stamp, None, &first, &exact)
        .unwrap());
    assert!(!db.chat_window_review_matches(owner.id, stamp).unwrap());
    let next = goal();
    assert!(!db
        .append_goal_prompt(
            &owner,
            stamp,
            Some(first.revision),
            &next,
            &prompt(&owner, &next)
        )
        .unwrap());
    assert_eq!(db.load_messages(owner.id).unwrap(), [exact]);
    let changed = db.update_session_title(owner.id, "Later title").unwrap();
    assert_eq!(db.session_goal(&changed).unwrap().as_ref(), Some(&first));
    assert!(db
        .compare_exchange_goal(&changed, Some(first.revision), Some(&next))
        .unwrap());
    assert_eq!(db.session_goal(&owner).unwrap(), Some(next));
}

#[test]
fn a_reviewed_goal_checks_the_full_owner_history_and_prior_goal_independently() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stale.db");
    let db = SqliteRepository::open(&path).unwrap();
    let peer = SqliteRepository::open(&path).unwrap();
    let owner = chat(&db);
    let first = save(&db, &owner);
    let next = goal();
    let stamp = db.review_prompt(&owner).unwrap().unwrap();
    let message = prompt(&owner, &next);
    let other = goal();
    assert!(peer
        .compare_exchange_goal(&owner, Some(first.revision), Some(&other))
        .unwrap());
    assert!(!db
        .append_goal_prompt(&owner, stamp, Some(first.revision), &next, &message)
        .unwrap());
    assert!(!db
        .append_goal_prompt(&owner, stamp, None, &next, &message)
        .unwrap());
    assert!(db.chat_window_review_matches(owner.id, stamp).unwrap());
    let renamed = peer.update_session_title(owner.id, "Updated").unwrap();
    assert!(!db
        .append_goal_prompt(&owner, stamp, Some(other.revision), &next, &message)
        .unwrap());
    assert_eq!(db.session_goal(&owner).unwrap().as_ref(), Some(&other));
    assert!(db.load_messages(owner.id).unwrap().is_empty());
    let ordinary = Message::text(owner.id, Role::User, "ordinary prompt", 22);
    assert!(peer
        .append_reviewed_prompt(&renamed, stamp, &ordinary)
        .unwrap());
    assert!(!db
        .append_goal_prompt(&renamed, stamp, Some(other.revision), &next, &message)
        .unwrap());
    assert_eq!(db.session_goal(&owner).unwrap().as_ref(), Some(&other));
    let fresh = db.review_prompt(&renamed).unwrap().unwrap();
    assert!(db
        .append_goal_prompt(&renamed, fresh, Some(other.revision), &next, &message)
        .unwrap());
    assert_eq!(peer.load_messages(owner.id).unwrap(), [ordinary, message]);
    assert_eq!(peer.session_goal(&owner).unwrap(), Some(next));
}

#[test]
fn failed_goal_or_prompt_writes_roll_back_both_records_and_keep_the_review() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("atomic.db");
    let db = SqliteRepository::open(&path).unwrap();
    let raw = Connection::open(&path).unwrap();
    let owner = chat(&db);
    let first = save(&db, &owner);
    let next = goal();
    let message = prompt(&owner, &next);
    let stamp = db.review_prompt(&owner).unwrap().unwrap();
    let attempt = || db.append_goal_prompt(&owner, stamp, Some(first.revision), &next, &message);
    for operation in [
        "UPDATE ON session_goals",
        "INSERT ON message_parts",
        "DELETE ON chat_window_reviews",
    ] {
        raw.execute_batch(&format!(
            "CREATE TRIGGER skip_write BEFORE {operation} BEGIN SELECT RAISE(IGNORE); END;"
        ))
        .unwrap();
        assert!(attempt().is_err(), "{operation}");
        raw.execute_batch("DROP TRIGGER skip_write").unwrap();
        assert!(db.chat_window_review_matches(owner.id, stamp).unwrap());
        assert_eq!(db.session_goal(&owner).unwrap().as_ref(), Some(&first));
        assert!(db.load_messages(owner.id).unwrap().is_empty());
    }
    assert!(attempt().unwrap());
    let reviewed = db.review_prompt(&owner).unwrap().unwrap();
    let third = goal();
    assert!(matches!(
        db.append_goal_prompt(&owner, reviewed, Some(next.revision), &third, &message),
        Err(StorageError::MessageAlreadyExists(_))
    ));
    assert_eq!(db.session_goal(&owner).unwrap(), Some(next));
    assert!(db.chat_window_review_matches(owner.id, reviewed).unwrap());
    assert_eq!(db.load_messages(owner.id).unwrap(), [message]);
}

#[test]
fn competing_goal_prompts_save_only_the_winning_objective_and_message() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("race.db");
    let db = SqliteRepository::open(&path).unwrap();
    let peer = SqliteRepository::open(&path).unwrap();
    let owner = chat(&db);
    let stamp = db.review_prompt(&owner).unwrap().unwrap();
    let gate = Barrier::new(2);
    let writer = |db: &SqliteRepository, objective: &str| {
        let next = SessionGoal {
            objective: objective.into(),
            ..goal()
        };
        let message = prompt(&owner, &next);
        gate.wait();
        db.append_goal_prompt(&owner, stamp, None, &next, &message)
            .unwrap()
            .then_some((next, message))
    };
    let (saved, prompt) = thread::scope(|s| {
        let left = s.spawn(|| writer(&db, "One"));
        let right = writer(&peer, "Two");
        left.join().unwrap().xor(right).expect("exactly one winner")
    });
    assert_eq!(db.session_goal(&owner).unwrap(), Some(saved));
    assert_eq!(peer.load_messages(owner.id).unwrap(), [prompt]);
}
