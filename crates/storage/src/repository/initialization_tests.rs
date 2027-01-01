use super::*;
use rusqlite::OpenFlags;

fn object_exists(db: &Connection, name: &str) -> bool {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name=?1)",
        [name],
        |row| row.get(0),
    )
    .unwrap()
}

fn base_database(path: &std::path::Path) -> Connection {
    let mut db = Connection::open(path).unwrap();
    configure_connection(&db).unwrap();
    apply_migrations(&mut db).unwrap();
    ensure_runtime_indexes(&db);
    db
}

#[test]
fn later_definition_failure_rolls_back_the_group_and_the_next_open_can_finish() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("new.db");
    let db = base_database(&path);
    // A preexisting index occupies the name of a table near the end of
    // setup. No earlier definition in that transaction should survive.
    db.execute("CREATE INDEX session_goals ON sessions(title)", [])
        .unwrap();
    assert!(SqliteRepository::open(&path).is_err());
    for name in [
        "session_agents",
        "session_side_threads",
        "session_archives",
        "chat_window_reviews",
    ] {
        assert!(!object_exists(&db, name), "{name} was partially installed");
    }
    assert_eq!(read_user_version(&db).unwrap(), LATEST_SCHEMA_VERSION);
    db.execute("DROP INDEX session_goals", []).unwrap();
    let repo = SqliteRepository::open(&path).unwrap();
    for name in [
        "session_agents",
        "session_side_threads",
        "session_archives",
        "session_goals",
        "chat_window_reviews",
        "chat_window_review_archived",
    ] {
        assert!(object_exists(&db, name), "missing {name}");
    }
    assert_eq!(repo.schema_version().unwrap(), LATEST_SCHEMA_VERSION);
}

#[test]
fn existing_history_installation_never_requires_a_write_slot() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ready.db");
    let repo = SqliteRepository::open(&path).unwrap();
    let record = repo
        .create_session(&NewSession::new("/workspace", "visible"))
        .unwrap();
    let mut writer = Connection::open(&path).unwrap();
    let transaction = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    transaction
        .execute("UPDATE sessions SET title='uncommitted'", [])
        .unwrap();
    for mode in [
        OpenFlags::SQLITE_OPEN_READ_ONLY,
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    ] {
        let mut second = Connection::open_with_flags(&path, mode).unwrap();
        second.busy_timeout(Duration::ZERO).unwrap();
        ensure_runtime_tables(&mut second).unwrap();
        assert!(second.is_autocommit());
        let title: String = second
            .query_row(
                "SELECT title FROM sessions WHERE id=?1",
                [record.id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(title, record.title);
    }
    transaction.rollback().unwrap();
}

#[test]
fn simultaneous_first_opens_keep_every_trigger_and_each_session() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("shared.db");
    let db = base_database(&path);
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for i in 0..4 {
            let barrier = &barrier;
            let path = &path;
            scope.spawn(move || {
                barrier.wait();
                let repo = SqliteRepository::open(path).unwrap();
                repo.create_session(&NewSession::new("/workspace", format!("chat {i}")))
                    .unwrap();
            });
        }
    });
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM sessions", [], |row| row
            .get::<_, u32>(0))
            .unwrap(),
        4
    );
    let expected = SqliteRepository::open_in_memory().unwrap();
    let triggers = |db: &Connection| {
        let mut stmt = db
            .prepare("SELECT name,sql FROM main.sqlite_schema WHERE type='trigger' ORDER BY name")
            .unwrap();
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    };
    let found = triggers(&db);
    assert!(found
        .iter()
        .any(|(name, _)| name == "chat_window_review_archived"));
    assert_eq!(found, triggers(&expected.lock().unwrap()));
}

#[test]
fn existing_marker_does_not_suppress_repair_of_missing_definitions() {
    let mut db = Connection::open_in_memory().unwrap();
    apply_migrations(&mut db).unwrap();
    ensure_runtime_tables(&mut db).unwrap();
    db.execute_batch("DROP TRIGGER chat_window_review_archived; DROP TABLE session_agents;")
        .unwrap();
    assert!(object_exists(&db, "chat_window_reviews"));
    ensure_runtime_tables(&mut db).unwrap();
    assert!(object_exists(&db, "chat_window_review_archived"));
    assert!(object_exists(&db, "session_agents"));
}
