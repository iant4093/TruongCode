//! Scoped local choices are independent of model-picker preferences and
//! transcript metadata. Use a second connection for visibility checks.

use opencode_core::{AgentMode, Message, ReasoningEffort as Effort, Role};
use opencode_storage::repository::{NewSession, SessionRecord, SqliteRepository};
use rusqlite::{Connection, OpenFlags};
use uuid::Uuid;

fn chat(db: &SqliteRepository) -> SessionRecord {
    db.create_session(&NewSession::new("/project", "base"))
        .unwrap()
}

fn build(db: &SqliteRepository, session: &SessionRecord) -> Option<Option<Effort>> {
    db.session_effort(session, "build", &session.model_id)
        .unwrap()
}

#[test]
fn explicit_default_and_custom_choices_survive_reopen_without_changing_recency() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("local.db");
    let db = SqliteRepository::open(&path).unwrap();
    let first = chat(&db);
    let second = chat(&db);
    assert_eq!(build(&db, &first), None);
    db.set_session_effort(&first, "build", "base", Some(Effort::XHigh))
        .unwrap();
    assert_eq!(build(&db, &first), Some(Some(Effort::XHigh)));
    db.set_session_effort(&first, "build", "base", None)
        .unwrap();
    assert_eq!(build(&db, &first), Some(None));
    assert_eq!(build(&db, &second), None);
    db.set_session_agent(first.id, Some("writer")).unwrap();
    assert_eq!(build(&db, &first), None);
    assert!(db
        .set_session_effort(&first, "build", "base", Some(Effort::High))
        .is_err());
    db.set_session_effort(&first, "writer", "custom", Some(Effort::Max))
        .unwrap();
    assert_eq!(db.session_effort(&first, "writer", "base").unwrap(), None);
    assert_eq!(db.session_effort(&first, "writer", "Custom").unwrap(), None);
    assert_eq!(db.session_effort(&first, "other", "custom").unwrap(), None);
    assert_eq!(db.get_session(first.id).unwrap().as_ref(), Some(&first));
    drop(db);
    let db = SqliteRepository::open(&path).unwrap();
    assert_eq!(
        db.session_effort(&first, "writer", "custom").unwrap(),
        Some(Some(Effort::Max))
    );
    db.set_session_effort(&first, "writer", "new", Some(Effort::Medium))
        .unwrap();
    assert_eq!(db.session_effort(&first, "writer", "custom").unwrap(), None);
    db.set_session_agent(first.id, None).unwrap();
    assert_eq!(build(&db, &first), Some(None));
    assert_eq!(db.get_session(first.id).unwrap().as_ref(), Some(&first));
    db.delete_session(first.id).unwrap();
    let raw = Connection::open(&path).unwrap();
    assert_eq!(
        raw.query_row("SELECT COUNT(*) FROM session_efforts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

fn rejected(db: &SqliteRepository, stale: &SessionRecord) {
    assert_eq!(build(db, stale), None);
    assert!(db
        .set_session_effort(stale, "build", &stale.model_id, None)
        .is_err());
    assert!(db.select_session_model(stale, "different", None).is_err());
}

#[test]
fn worker_foreign_and_stale_records_cannot_access_or_change_another_scope() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let parent = chat(&db);
    db.set_session_effort(&parent, "build", "base", Some(Effort::High))
        .unwrap();
    for stale in [
        SessionRecord {
            workspace_path: "/foreign".into(),
            ..parent.clone()
        },
        SessionRecord {
            model_id: "other".into(),
            ..parent.clone()
        },
        SessionRecord {
            created_at: parent.created_at + 1,
            ..parent.clone()
        },
        SessionRecord {
            parent_id: Some(Uuid::new_v4()),
            ..parent.clone()
        },
        SessionRecord {
            id: Uuid::new_v4(),
            ..parent.clone()
        },
    ] {
        rejected(&db, &stale);
    }
    let worker = db
        .create_session(&NewSession::new("/project", "base").with_parent_id(parent.id))
        .unwrap();
    rejected(&db, &worker);
    rejected(
        &db,
        &SessionRecord {
            parent_id: None,
            ..worker.clone()
        },
    );
    for bad in ["", " ", " base", "base\n", "mod\0el"] {
        assert!(db.select_session_model(&parent, bad, None).is_err());
        assert!(db
            .set_session_effort(&parent, "build", bad, Some(Effort::High))
            .is_err());
    }
    assert!(db
        .set_session_effort(&parent, "build", "wrong", None)
        .is_err());
    assert_eq!(build(&db, &parent), Some(Some(Effort::High)));
    db.delete_session(parent.id).unwrap();
    rejected(&db, &parent);
}

#[test]
fn moving_or_changing_the_base_model_cannot_revive_old_agent_picks() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let original = chat(&db);
    db.set_session_effort(&original, "build", "base", Some(Effort::Low))
        .unwrap();
    db.update_session_model(original.id, "base").unwrap();
    assert_eq!(build(&db, &original), Some(Some(Effort::Low)));
    db.set_session_agent(original.id, Some("review")).unwrap();
    db.set_session_effort(&original, "review", "custom", Some(Effort::Low))
        .unwrap();
    let changed = db.update_session_model(original.id, "other").unwrap();
    rejected(&db, &original);
    assert_eq!(
        db.session_effort(&changed, "review", "custom").unwrap(),
        None
    );
    let back = db.update_session_model(original.id, "base").unwrap();
    assert_eq!(db.session_effort(&back, "review", "custom").unwrap(), None);
    db.set_session_agent(back.id, None).unwrap();
    assert_eq!(build(&db, &back), None);
    db.set_session_effort(&back, "build", "base", Some(Effort::High))
        .unwrap();
    let moved = db
        .move_session_to_workspace(back.id, "/different")
        .unwrap()
        .session;
    rejected(&db, &back);
    assert_eq!(build(&db, &moved), None);
    let returned = db
        .move_session_to_workspace(moved.id, "/project")
        .unwrap()
        .session;
    assert_eq!(build(&db, &returned), None);
}

#[test]
fn selecting_a_model_resets_all_primaries_preserving_the_live_title_and_read_only_mode() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let row = chat(&db);
    db.set_session_effort(&row, "build", "base", Some(Effort::XHigh))
        .unwrap();
    db.set_session_agent(row.id, Some("review")).unwrap();
    db.set_session_effort(&row, "review", "custom", Some(Effort::High))
        .unwrap();
    db.update_session_title(row.id, "new title").unwrap();
    let latest = db.update_session_mode(row.id, AgentMode::Plan).unwrap();
    let chosen = db.select_session_model(&row, "new-model", None).unwrap();
    assert_eq!(chosen.model_id, "new-model");
    assert_eq!(chosen.title, latest.title);
    assert_eq!(chosen.mode, AgentMode::Plan);
    assert!(chosen.updated_at > latest.updated_at);
    assert_eq!(db.get_session_agent(row.id).unwrap(), None);
    assert_eq!(build(&db, &chosen), Some(None));
    rejected(&db, &row);
    db.set_session_agent(row.id, Some("review")).unwrap();
    assert_eq!(
        db.session_effort(&chosen, "review", "custom").unwrap(),
        None
    );
    db.set_session_effort(&chosen, "review", "custom", Some(Effort::Medium))
        .unwrap();
    let preset = db
        .select_session_model(&chosen, "new-model", Some(Effort::Low))
        .unwrap();
    assert_eq!(build(&db, &preset), Some(Some(Effort::Low)));
    db.set_session_agent(row.id, Some("review")).unwrap();
    assert_eq!(
        db.session_effort(&preset, "review", "custom").unwrap(),
        None
    );
}

#[test]
fn selecting_a_model_rolls_back_the_whole_change_on_any_rejected_or_ignored_write() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.db");
    let db = SqliteRepository::open(&path).unwrap();
    let other = SqliteRepository::open(&path).unwrap();
    let raw = Connection::open(&path).unwrap();
    let chat = chat(&db);
    db.set_session_effort(&chat, "build", "base", Some(Effort::Low))
        .unwrap();
    db.set_session_agent(chat.id, Some("review")).unwrap();
    db.set_session_effort(&chat, "review", "custom", Some(Effort::Max))
        .unwrap();
    for target in [
        "UPDATE ON sessions",
        "DELETE ON session_agents",
        "DELETE ON session_efforts",
        "INSERT ON session_efforts",
    ] {
        for action in ["RAISE(ABORT, 'failure')", "RAISE(IGNORE)"] {
            raw.execute_batch(&format!(
                "CREATE TRIGGER reject_model BEFORE {target} BEGIN SELECT {action}; END;"
            ))
            .unwrap();
            let attempted = db.select_session_model(&chat, "changed", None);
            let same_model = db.select_session_model(&chat, "base", Some(Effort::Max));
            raw.execute_batch("DROP TRIGGER reject_model").unwrap();
            assert!(attempted.is_err(), "{target} {action}");
            assert!(same_model.is_err(), "same model {target} {action}");
            assert_eq!(other.get_session(chat.id).unwrap().as_ref(), Some(&chat));
            assert_eq!(
                other.get_session_agent(chat.id).unwrap().as_deref(),
                Some("review")
            );
            assert_eq!(
                other.session_effort(&chat, "review", "custom").unwrap(),
                Some(Some(Effort::Max))
            );
            assert_eq!(
                raw.query_row("SELECT COUNT(*) FROM session_efforts", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                2
            );
        }
    }
}

#[test]
fn only_local_same_model_primary_forks_inherit_explicit_choices() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.db");
    let db = SqliteRepository::open(&path).unwrap();
    let row = chat(&db);
    let user = Message::text(row.id, Role::User, "inspect", 1);
    db.append_message(&user).unwrap();
    let row = db.get_session(row.id).unwrap().unwrap();
    db.set_session_effort(&row, "build", "base", None).unwrap();
    db.set_session_agent(row.id, Some("review")).unwrap();
    db.set_session_effort(&row, "review", "custom", Some(Effort::High))
        .unwrap();
    let review = Some("review");
    let (checked, _) = db.review_fork(&row, review).unwrap();
    for copy in [
        db.fork_session_copy(&row, "copy", review, true).unwrap(),
        db.fork_session_for_run(&row, NewSession::new("/project", "base"), review, review)
            .unwrap(),
        db.fork_session_copy_before(&checked, Some(user.id), "edit")
            .unwrap()
            .0,
    ] {
        let fork = copy.session;
        assert_eq!(
            db.session_effort(&fork, "review", "custom").unwrap(),
            Some(Some(Effort::High))
        );
        db.set_session_effort(&fork, "review", "custom", None)
            .unwrap();
        assert_eq!(
            db.session_effort(&row, "review", "custom").unwrap(),
            Some(Some(Effort::High))
        );
        db.set_session_agent(fork.id, None).unwrap();
        assert_eq!(build(&db, &fork), Some(None));
    }
    let direct = db
        .fork_session_from_message(row.id, user.id, "branch")
        .unwrap();
    assert_eq!(build(&db, &direct.session), Some(None));
    let new_model = db
        .fork_session_for_run(
            &row,
            NewSession::new("/project", "different"),
            review,
            review,
        )
        .unwrap()
        .session;
    assert_eq!(
        db.session_effort(&new_model, "review", "custom").unwrap(),
        None
    );

    let worker = db
        .create_session(&NewSession::new("/project", "base").with_parent_id(row.id))
        .unwrap();
    // A stale row left by another writer must never grant a worker a choice.
    let raw = Connection::open(&path).unwrap();
    raw.execute(
        "INSERT INTO session_efforts VALUES (?1, 'build', 'base', 'high')",
        [worker.id.to_string()],
    )
    .unwrap();
    let promoted = db
        .fork_session_copy(&worker, "independent", None, false)
        .unwrap();
    assert_eq!(build(&db, &promoted.session), None);
}

#[test]
fn failed_or_ignored_fork_copy_rolls_back_the_session_and_lineage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.db");
    let db = SqliteRepository::open(&path).unwrap();
    let raw = Connection::open(&path).unwrap();
    let row = chat(&db);
    db.set_session_effort(&row, "build", "base", Some(Effort::High))
        .unwrap();
    for action in ["RAISE(ABORT, 'read only')", "RAISE(IGNORE)"] {
        raw.execute_batch(&format!(
            "CREATE TRIGGER reject_copy BEFORE INSERT ON session_efforts
             BEGIN SELECT {action}; END;"
        ))
        .unwrap();
        assert!(db.fork_session_copy(&row, "rejected", None, false).is_err());
        raw.execute_batch("DROP TRIGGER reject_copy").unwrap();
        assert_eq!(db.list_sessions().unwrap(), std::slice::from_ref(&row));
        assert!(db.workspace_fork_origins("/project").unwrap().is_empty());
        assert_eq!(build(&db, &row), Some(Some(Effort::High)));
    }
}

#[test]
fn read_only_legacy_database_never_infers_choices_from_an_imported_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    let db = SqliteRepository::open(&path).unwrap();
    let row = chat(&db);
    db.append_message(&Message::text(
        row.id,
        Role::Assistant,
        r#"{"model_id":"base","reasoning_effort":"high"}"#,
        1,
    ))
    .unwrap();
    assert_eq!(build(&db, &row), None);
    drop(db);
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch(
        "DROP TRIGGER forget_session_efforts_on_change;
         DROP TABLE session_efforts;
         UPDATE message_parts SET payload_json='invalid JSON';",
    )
    .unwrap();
    let readonly = SqliteRepository::from_connection(
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(),
    )
    .unwrap();
    assert_eq!(build(&readonly, &row), None);
    assert!(!raw.table_exists(None, "session_efforts").unwrap());
    let writer = SqliteRepository::open(&path).unwrap();
    assert_eq!(build(&writer, &row), None);
    writer
        .set_session_effort(&row, "build", "base", Some(Effort::Minimal))
        .unwrap();
    assert_eq!(build(&readonly, &row), Some(Some(Effort::Minimal)));
    assert!(readonly
        .set_session_effort(&row, "build", "base", None)
        .is_err());
    raw.execute_batch("UPDATE session_efforts SET effort = 'unknown-raw-value';")
        .unwrap();
    let error = writer.session_effort(&row, "build", "base").unwrap_err();
    assert!(!error.to_string().contains("unknown-raw-value"));
}

#[test]
fn an_old_picker_cannot_change_an_agent_or_model_after_a_move_or_another_choice() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("choices.db");
    let db = SqliteRepository::open(&path).unwrap();
    let elsewhere = SqliteRepository::open(&path).unwrap();
    let first = chat(&db);
    db.set_session_effort(&first, "build", "base", Some(Effort::High))
        .unwrap();
    elsewhere
        .select_session_agent(&first, "build", Some("review"))
        .unwrap();
    assert!(db
        .select_session_agent(&first, "build", Some("critic"))
        .is_err());
    assert!(db
        .select_session_model_for(&first, "next", None, Some("build"))
        .is_err());
    assert_eq!(db.get_session(first.id).unwrap().as_ref(), Some(&first));
    assert_eq!(
        db.get_session_agent(first.id).unwrap().as_deref(),
        Some("review")
    );
    db.select_session_agent(&first, "review", None).unwrap();
    assert_eq!(build(&elsewhere, &first), Some(Some(Effort::High)));
    elsewhere
        .move_session_to_workspace(first.id, "/elsewhere")
        .unwrap();
    assert!(db
        .select_session_agent(&first, "build", Some("review"))
        .is_err());
    assert!(db
        .select_session_model_for(&first, "next", None, Some("build"))
        .is_err());
    assert_eq!(elsewhere.get_session_agent(first.id).unwrap(), None);
    let second = chat(&db);
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch("CREATE TRIGGER ignore_pick BEFORE INSERT ON session_agents BEGIN SELECT RAISE(IGNORE); END;").unwrap();
    assert!(db
        .select_session_agent(&second, "build", Some("critic"))
        .is_err());
    assert!(db
        .select_session_agent(&second, "build", Some("build"))
        .is_err());
    assert_eq!(elsewhere.get_session_agent(second.id).unwrap(), None);
}

#[test]
fn terminal_picks_keep_the_primary_and_commit_only_the_displayed_model_and_effort() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("local.db");
    let db = SqliteRepository::open(&path).unwrap();
    let other = SqliteRepository::open(&path).unwrap();
    let row = chat(&db);
    db.set_session_effort(&row, "build", "base", Some(Effort::Low))
        .unwrap();
    db.set_session_agent(row.id, Some("writer")).unwrap();
    let renamed = other.update_session_title(row.id, "new title").unwrap();
    let latest = other.update_session_mode(row.id, AgentMode::Plan).unwrap();
    assert!(db
        .change_primary_model(&row, "build", "changed", Some(None))
        .is_err());
    assert_eq!(other.get_session(row.id).unwrap().unwrap(), latest);
    let same = db
        .change_primary_model(&row, "writer", "base", Some(Some(Effort::High)))
        .unwrap();
    assert_eq!(same, latest);
    assert_eq!(
        other.session_effort(&same, "writer", "base").unwrap(),
        Some(Some(Effort::High))
    );
    db.set_session_agent(row.id, None).unwrap();
    assert_eq!(build(&other, &same), Some(Some(Effort::Low)));
    db.set_session_agent(row.id, Some("writer")).unwrap();

    let next = db
        .change_primary_model(&row, "writer", "next", Some(None))
        .unwrap();
    assert_eq!(
        other.get_session_agent(row.id).unwrap().as_deref(),
        Some("writer")
    );
    assert_eq!(other.get_session(row.id).unwrap().unwrap(), next);
    assert_eq!(next.title, renamed.title);
    assert_eq!(next.mode, AgentMode::Plan);
    assert!(next.updated_at > latest.updated_at);
    assert_eq!(
        other.session_effort(&next, "writer", "next").unwrap(),
        Some(None)
    );
    assert!(db
        .change_primary_model(&row, "writer", "base", Some(Some(Effort::Low)))
        .is_err());
    let plain = db
        .change_primary_model(&next, "writer", "base", None)
        .unwrap();
    assert_eq!(
        other.session_effort(&plain, "writer", "base").unwrap(),
        None
    );
    other.set_session_agent(row.id, None).unwrap();
    assert_eq!(build(&db, &plain), None);
    other.move_session_to_workspace(row.id, "/another").unwrap();
    assert!(db
        .change_primary_model(&plain, "build", "next", None)
        .is_err());
    assert_eq!(other.get_session(row.id).unwrap().unwrap().model_id, "base");
}

#[test]
fn terminal_picks_rollback_the_route_and_previous_preferences_on_an_ignored_effort_write() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("local.db");
    let db = SqliteRepository::open(&path).unwrap();
    let row = chat(&db);
    db.set_session_effort(&row, "build", "base", Some(Effort::Medium))
        .unwrap();
    let client = Connection::open(&path).unwrap();
    for statement in [
        "UPDATE OF model_id ON sessions",
        "INSERT ON session_efforts",
    ] {
        client
            .execute_batch(&format!(
                "CREATE TRIGGER ignore_pick BEFORE {statement} BEGIN SELECT RAISE(IGNORE); END;"
            ))
            .unwrap();
        assert!(db
            .change_primary_model(&row, "build", "new", Some(Some(Effort::High)))
            .is_err());
        assert_eq!(db.get_session(row.id).unwrap().unwrap(), row);
        assert_eq!(build(&db, &row), Some(Some(Effort::Medium)));
        client.execute_batch("DROP TRIGGER ignore_pick;").unwrap();
    }
    let next = db
        .change_primary_model(&row, "build", "new", Some(Some(Effort::High)))
        .unwrap();
    assert_eq!(build(&db, &next), Some(Some(Effort::High)));
}
