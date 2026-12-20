use opencode_storage::repository::{NewSession, SqliteRepository};

#[test]
fn new_chat_settings_commit_together_and_reject_partial_or_worker_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions.db");
    let repo = SqliteRepository::open(&path).unwrap();
    let from_elsewhere = SqliteRepository::open(&path).unwrap();
    let row = NewSession::new("/local", "test");
    let stored = repo
        .create_session_with_settings(&row, Some("reviewer"), Some("notes"))
        .unwrap();
    assert_eq!(
        from_elsewhere
            .get_session_agent(stored.id)
            .unwrap()
            .as_deref(),
        Some("reviewer")
    );
    assert_eq!(
        from_elsewhere
            .session_directory(stored.id, "/local")
            .unwrap()
            .as_deref(),
        Some("notes")
    );
    let worker = row.clone().with_parent_id(stored.id);
    assert!(repo
        .create_session_with_settings(&worker, Some("reviewer"), None)
        .is_err());
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection.execute_batch("CREATE TRIGGER reject_directory BEFORE INSERT ON session_manual_cwd BEGIN SELECT RAISE(ABORT,'read only'); END;").unwrap();
    assert!(repo
        .create_session_with_settings(&row, Some("reviewer"), Some("notes"))
        .is_err());
    assert_eq!(from_elsewhere.list_sessions().unwrap(), vec![stored]);
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM session_agents", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}
