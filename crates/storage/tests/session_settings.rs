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

#[test]
fn new_chat_commits_effort_for_the_reviewed_primary_and_model_only() {
    use opencode_core::ReasoningEffort;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions.db");
    let repo = SqliteRepository::open(&path).unwrap();
    let other = SqliteRepository::open(&path).unwrap();
    let new = NewSession::new("/local", "base");
    let default = repo
        .create_session_with_effort(&new, None, None, "base", None)
        .unwrap();
    assert_eq!(
        other.session_effort(&default, "build", "base").unwrap(),
        Some(None)
    );
    let inherited = repo.create_session_with_settings(&new, None, None).unwrap();
    assert_eq!(
        other.session_effort(&inherited, "build", "base").unwrap(),
        None
    );
    let row = repo
        .create_session_with_effort(
            &new,
            Some("review"),
            Some("docs"),
            "custom",
            Some(ReasoningEffort::High),
        )
        .unwrap();
    assert_eq!(
        other.session_effort(&row, "review", "custom").unwrap(),
        Some(Some(ReasoningEffort::High))
    );
    assert_eq!(
        other.get_session_agent(row.id).unwrap().as_deref(),
        Some("review")
    );
    assert_eq!(
        other
            .session_directory(row.id, "/local")
            .unwrap()
            .as_deref(),
        Some("docs")
    );
    assert_eq!(row.model_id, "base");
    assert_eq!(row.created_at, row.updated_at);
    let before = other.list_sessions().unwrap();
    assert!(repo
        .create_session_with_effort(&new, None, None, "unrelated", None)
        .is_err());
    assert!(repo
        .create_session_with_effort(&new.with_parent_id(row.id), None, None, "base", None)
        .is_err());
    assert_eq!(other.list_sessions().unwrap(), before);
}

#[test]
fn failed_or_ignored_settings_writes_never_publish_a_partial_chat() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions.db");
    let repo = SqliteRepository::open(&path).unwrap();
    let raw = rusqlite::Connection::open(&path).unwrap();
    let new = NewSession::new("/local", "base");
    let tables = [
        "sessions",
        "session_agents",
        "session_manual_cwd",
        "session_efforts",
    ];
    for target in tables {
        for failure in ["RAISE(IGNORE)", "RAISE(ABORT, 'failure')"] {
            raw.execute_batch(&format!(
                "CREATE TRIGGER reject_new BEFORE INSERT ON {target}
                 BEGIN SELECT {failure}; END;"
            ))
            .unwrap();
            let created =
                repo.create_session_with_effort(&new, Some("review"), Some("docs"), "custom", None);
            raw.execute_batch("DROP TRIGGER reject_new").unwrap();
            assert!(created.is_err(), "{failure} on {target}");
            for table in tables {
                let count: i64 = raw
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })
                    .unwrap();
                assert_eq!(count, 0, "unexpected row in {table}");
            }
        }
    }
}

#[test]
fn generated_and_reviewed_titles_are_compared_inside_the_writer_transaction() {
    use opencode_core::agent::MessageStore;
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("titles.db");
    let chat = SqliteRepository::open(&path).unwrap();
    let editor = SqliteRepository::open(&path).unwrap();
    let blank = chat
        .create_session(&NewSession::new("/local", "test"))
        .unwrap();
    let before = chat.session_title(blank.id).unwrap().unwrap();
    assert!(before.is_empty());
    let manual = editor.update_session_title(blank.id, "My name").unwrap();
    assert_eq!(
        chat.set_generated_title_if_blank(blank.id, "Too late")
            .unwrap(),
        None
    );
    assert_eq!(
        chat.rename_reviewed_session(&blank, "Too late").unwrap(),
        None
    );
    assert_eq!(chat.get_session(blank.id).unwrap().as_ref(), Some(&manual));
    let mut different = manual.clone();
    different.workspace_path = "/elsewhere".to_owned();
    assert_eq!(
        chat.rename_reviewed_session(&different, "Elsewhere")
            .unwrap(),
        None
    );
    editor.set_session_archived(blank.id, true).unwrap();
    assert_eq!(
        chat.rename_reviewed_session(&manual, "Archived").unwrap(),
        None
    );
    editor.set_session_archived(blank.id, false).unwrap();
    let renamed = chat
        .rename_reviewed_session(&manual, "Accepted")
        .unwrap()
        .unwrap();
    assert_eq!(renamed.title, "Accepted");
    assert!(renamed.updated_at > manual.updated_at);
    assert_eq!(
        chat.rename_reviewed_session(&manual, "Replayed").unwrap(),
        None
    );
    assert_eq!(editor.get_session(blank.id).unwrap(), Some(renamed));
    let child = chat
        .create_session(&NewSession::new("/local", "test").with_parent_id(blank.id))
        .unwrap();
    assert_eq!(
        chat.rename_reviewed_session(&child, "Worker").unwrap(),
        None
    );
    let other = chat
        .create_session(&NewSession::new("/local", "test").with_title("  "))
        .unwrap();
    editor.set_session_archived(other.id, true).unwrap();
    assert_eq!(
        chat.set_generated_title_if_blank(other.id, "Later")
            .unwrap(),
        None
    );
    editor.set_session_archived(other.id, false).unwrap();
    let saved = chat
        .set_generated_title_if_blank(other.id, "First")
        .unwrap()
        .unwrap();
    let row = editor.get_session(other.id).unwrap().unwrap();
    assert_eq!(row.title, "First");
    assert_eq!(row.updated_at, saved);
    assert_eq!(
        chat.set_generated_title_if_blank(other.id, "Second")
            .unwrap(),
        None
    );
    editor.delete_session(other.id).unwrap();
    assert_eq!(
        chat.set_generated_title_if_blank(other.id, "Deleted")
            .unwrap(),
        None
    );
}
