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
        "INSERT ON session_goal_prompts",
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

fn start_bound(db: &SqliteRepository, owner: &SessionRecord) -> (SessionGoal, Message) {
    let start = goal();
    let message = prompt(owner, &start);
    let stamp = db.review_prompt(owner).unwrap().unwrap();
    assert!(db
        .append_goal_prompt(owner, stamp, None, &start, &message)
        .unwrap());
    (start, message)
}

#[test]
fn rewind_clears_only_the_exact_kickoff_of_a_paused_or_completed_goal() {
    for bound in [true, false] {
        for complete in [false, true] {
            for at in 0..3 {
                let db = SqliteRepository::open_in_memory().unwrap();
                let owner = chat(&db);
                let first = Message::text(owner.id, Role::User, "Earlier", 11);
                db.append_message(&first).unwrap();
                let owner = db.get_session(owner.id).unwrap().unwrap();
                let (initial, kickoff) = if bound {
                    start_bound(&db, &owner)
                } else {
                    let first = save(&db, &owner);
                    let duplicate = prompt(&owner, &first);
                    db.append_message(&duplicate).unwrap();
                    (first, duplicate)
                };
                let progress = SessionGoal {
                    revision: Uuid::new_v4(),
                    rounds: 2,
                    complete,
                    ..initial.clone()
                };
                let owner = db.get_session(owner.id).unwrap().unwrap();
                assert!(db
                    .save_goal_progress(&owner, initial.revision, &progress)
                    .unwrap());
                let duplicate = prompt(&owner, &progress);
                db.append_message(&duplicate).unwrap();
                let boundary = [first.id, kickoff.id, duplicate.id][at];
                let plan = db.plan_rewind_to_message(owner.id, boundary).unwrap();
                let result = db.apply_rewind(&plan).unwrap();
                assert_eq!(db.load_messages(owner.id).unwrap().len(), at);
                let expected = (!bound || at == 2).then_some(&progress);
                assert_eq!(db.session_goal(&result.session).unwrap().as_ref(), expected);
                assert_eq!(
                    db.session_goal_snapshot(owner.id)
                        .unwrap()
                        .unwrap()
                        .1
                        .as_ref(),
                    expected
                );
                if expected.is_none() {
                    let stale = SessionGoal {
                        revision: Uuid::new_v4(),
                        ..progress.clone()
                    };
                    assert!(!db
                        .save_goal_progress(&result.session, progress.revision, &stale)
                        .unwrap());
                }
            }
        }
    }
}

#[test]
fn identical_standalone_replacement_is_independent_and_a_changed_objective_is_not_progress() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let owner = chat(&db);
    let (initial, kickoff) = start_bound(&db, &owner);
    let changed = SessionGoal {
        objective: "Different".into(),
        ..goal()
    };
    assert!(!db
        .save_goal_progress(&owner, initial.revision, &changed)
        .unwrap());
    let replacement = goal();
    assert!(db
        .compare_exchange_goal(&owner, Some(initial.revision), Some(&replacement))
        .unwrap());
    assert!(!db
        .save_goal_progress(&owner, initial.revision, &goal())
        .unwrap());
    let removed = db
        .apply_rewind(&db.plan_rewind_to_message(owner.id, kickoff.id).unwrap())
        .unwrap();
    assert_eq!(
        db.session_goal(&removed.session).unwrap(),
        Some(replacement.clone())
    );
    assert!(db
        .compare_exchange_goal(&removed.session, Some(replacement.revision), None)
        .unwrap());
    db.append_message(&kickoff).unwrap();
    assert_eq!(db.session_goal(&owner).unwrap(), None);
}

#[test]
fn an_exact_replay_requires_the_same_message_owner_position_time_and_content() {
    for mutation in 0..8 {
        let db = SqliteRepository::open_in_memory().unwrap();
        let owner = chat(&db);
        let (initial, mut kickoff) = start_bound(&db, &owner);
        let plan = db.plan_rewind_to_message(owner.id, kickoff.id).unwrap();
        db.apply_rewind(&plan).unwrap();
        assert_eq!(db.session_goal(&owner).unwrap(), None);
        match mutation {
            0 => {}
            1 => kickoff.id = Uuid::new_v4(),
            2 => kickoff.created_at += 1,
            3 => kickoff.session_id = chat(&db).id,
            4 => {
                kickoff.parts = vec![MessagePart::Text {
                    text: "Edited".into(),
                }]
            }
            5 => kickoff.parts.push(MessagePart::Text {
                text: "More".into(),
            }),
            6 => kickoff.role = Role::Assistant,
            _ => {
                db.append_message(&Message::text(owner.id, Role::User, "Other", 1))
                    .unwrap();
            }
        }
        db.append_message(&kickoff).unwrap();
        if mutation == 0 {
            let saved = db.session_goal(&owner).unwrap().unwrap();
            assert_ne!(saved.revision, initial.revision);
            assert_eq!(saved.objective, initial.objective);
            assert!(!db
                .save_goal_progress(&owner, initial.revision, &goal())
                .unwrap());
        } else {
            assert_eq!(db.session_goal(&owner).unwrap(), None);
            if mutation == 3 {
                assert_eq!(
                    db.session_goal_snapshot(kickoff.session_id)
                        .unwrap()
                        .unwrap()
                        .1,
                    None
                );
            }
        }
    }
}

#[test]
fn failure_to_unlink_the_objective_rolls_back_the_rewind_and_keeps_progress() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("progress.db");
    let db = SqliteRepository::open(&file).unwrap();
    let owner = chat(&db);
    let (initial, kickoff) = start_bound(&db, &owner);
    let raw = Connection::open(&file).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER block_goal BEFORE DELETE ON session_goals
        BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let plan = db.plan_rewind_to_message(owner.id, kickoff.id).unwrap();
    assert!(db.apply_rewind(&plan).is_err());
    assert_eq!(db.session_goal(&owner).unwrap(), Some(initial.clone()));
    assert_eq!(db.load_messages(owner.id).unwrap(), [kickoff]);
    raw.execute_batch("DROP TRIGGER block_goal;").unwrap();
    db.apply_rewind(&plan).unwrap();
    assert_eq!(db.session_goal(&owner).unwrap(), None);
    let fingerprint: Vec<u8> = raw
        .query_row("SELECT fingerprint FROM session_goal_rewinds", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(fingerprint.len(), 32);
    assert_eq!(
        raw.query_row("SELECT count(*) FROM session_goals", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert!(db.delete_session(owner.id).unwrap());
    assert_eq!(
        raw.query_row("SELECT count(*) FROM session_goal_rewinds", [], |row| row
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
}

#[test]
fn reused_position_and_delayed_edits_do_not_resurrect_discarded_progress() {
    for replace_id in [false, true] {
        let db = SqliteRepository::open_in_memory().unwrap();
        let owner = chat(&db);
        let (_, kickoff) = start_bound(&db, &owner);
        let rewind = |message| {
            let plan = db.plan_rewind_to_message(owner.id, message).unwrap();
            db.apply_rewind(&plan).unwrap();
        };
        rewind(kickoff.id);
        let mut alternate = kickoff.clone();
        if replace_id {
            alternate.id = Uuid::new_v4();
        }
        alternate.parts = vec![MessagePart::Text {
            text: "Alternate branch".into(),
        }];
        db.append_message(&alternate).unwrap();
        assert_eq!(db.session_goal(&owner).unwrap(), None);
        alternate.parts = kickoff.parts.clone();
        db.save_message(&alternate).unwrap();
        db.append_message(&Message::text(owner.id, Role::User, "More", 2))
            .unwrap();
        assert_eq!(db.session_goal(&owner).unwrap(), None);
        rewind(alternate.id);
        db.append_message(&kickoff).unwrap();
        assert_eq!(db.session_goal(&owner).unwrap(), None);
    }
}

#[test]
fn progress_and_recovery_receipts_are_atomic_with_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("failed-writes.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = chat(&db);
    let (initial, kickoff) = start_bound(&db, &owner);
    let raw = Connection::open(&path).unwrap();
    let block = |op: &str| {
        raw.execute_batch(&format!(
            "CREATE TRIGGER skip_write BEFORE {op} BEGIN SELECT RAISE(IGNORE); END;"
        ))
        .unwrap()
    };
    let unblock = || raw.execute_batch("DROP TRIGGER skip_write;").unwrap();
    let next = SessionGoal {
        revision: Uuid::new_v4(),
        rounds: 6,
        ..initial.clone()
    };
    block("INSERT ON session_goal_prompts");
    assert!(db
        .save_goal_progress(&owner, initial.revision, &next)
        .is_err());
    unblock();
    assert_eq!(db.session_goal(&owner).unwrap(), Some(initial));
    let plan = db.plan_rewind_to_message(owner.id, kickoff.id).unwrap();
    block("INSERT ON session_goal_rewinds");
    assert!(db.apply_rewind(&plan).is_err());
    unblock();
    assert_eq!(
        db.load_messages(owner.id).unwrap(),
        std::slice::from_ref(&kickoff)
    );
    db.apply_rewind(&plan).unwrap();
    for op in [
        "DELETE ON session_goal_rewinds",
        "INSERT ON session_goals",
        "INSERT ON session_goal_prompts",
    ] {
        block(op);
        assert!(db.append_message(&kickoff).is_err(), "{op}");
        unblock();
        assert!(db.load_messages(owner.id).unwrap().is_empty());
        assert_eq!(db.session_goal(&owner).unwrap(), None);
    }
    db.append_message(&kickoff).unwrap();
    assert_eq!(
        db.session_goal(&owner).unwrap().unwrap().objective,
        next.objective
    );
}
