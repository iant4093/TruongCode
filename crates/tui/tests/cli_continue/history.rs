//! Real session selection and transcript decoding are distinct failure paths.
use super::*;

const RECOVERY: &str =
    "Cannot open local session history. Check the database and its SQLite files.";
const DECODE: &str = "Cannot read local chat history. Check the database and its SQLite files.";

async fn fixture() -> (TestEnv, MockCassetteServer, SqliteRepository, String) {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "history", "recovered")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    db.append_message(&Message::text(source.id, Role::User, "PRIVATE_BODY", 1))
        .unwrap();
    (env, server, db, source.id.to_string())
}

#[tokio::test]
async fn unreadable_continuation_keeps_stored_selection_out_of_cli_diagnostics() {
    let (env, server, db, id) = fixture().await;
    let before = db.list_sessions().unwrap();
    let connection = rusqlite::Connection::open(env.db_path()).unwrap();
    assert_eq!(
        connection
            .execute("UPDATE sessions SET mode='PRIVATE_MODE'", [])
            .unwrap(),
        1
    );
    for options in [
        &["-c"][..],
        &["--session", &id, "--json"],
        &["-s", &id, "--fork", "--format=text"],
        &["-c", "--fork", "--format=opencode"],
        &["-s", &id, "--format=opencode"],
    ] {
        let args = [&["run", "PRIVATE_PROMPT"][..], options].concat();
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "corrupt mode");
        if options.contains(&"--format=opencode") {
            assert!(out.stderr.is_empty());
            let event: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(event["type"], "error");
            assert_eq!(event["sessionID"], "");
            assert_eq!(
                event["error"]["message"],
                "The local session database is unavailable."
            );
            let text = stdout_of(&out);
            assert!(!text.contains("PRIVATE") && !text.contains(&id));
            assert!(!text.contains(&normalize_path(&env.workspace)));
        } else {
            assert!(out.stdout.is_empty());
            assert_eq!(stderr_of(&out).trim(), format!("error: {RECOVERY}"));
        }
        assert!(!env.state_home.join("opencode-rs").exists());
        assert_eq!(server.request_count(), 0);
    }
    assert_eq!(
        connection
            .execute(
                "UPDATE sessions SET mode='build' WHERE mode='PRIVATE_MODE'",
                []
            )
            .unwrap(),
        1
    );
    assert_eq!(db.list_sessions().unwrap(), before);
    let out = env
        .run_cli(
            &["run", "-s", &id, "continue", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "repaired selection");
    assert_eq!(
        first_session_id(&parse_events(&stdout_of(&out))).to_string(),
        id
    );
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn damaged_message_row_is_private_in_fork_and_both_live_error_streams() {
    let (env, server, db, id) = fixture().await;
    let connection = rusqlite::Connection::open(env.db_path()).unwrap();
    assert_eq!(
        connection
            .execute("UPDATE messages SET role='PRIVATE_ROLE'", [])
            .unwrap(),
        1
    );
    for format in ["text", "json", "opencode"] {
        for fork in [false, true] {
            let mut args = vec!["run", "PRIVATE_PROMPT", "--format", format];
            if fork {
                args.extend(["-s", &id, "--fork"]);
            } else {
                args.push("-c");
            }
            let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&out, 1, "corrupt message");
            let stdout = stdout_of(&out);
            let stderr = stderr_of(&out);
            for private in ["PRIVATE", "messages.role", TEST_API_KEY] {
                assert!(!stdout.contains(private) && !stderr.contains(private));
            }
            assert!(!stderr.contains(&normalize_path(&env.workspace)));
            if format == "opencode" {
                let event: Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(event["type"], "error");
                assert_eq!(event["error"]["type"], "unknown");
                if fork {
                    assert_eq!(event["sessionID"], "");
                    assert!(stderr.is_empty());
                } else {
                    assert_eq!(event["sessionID"], id);
                    assert_eq!(
                        event["error"]["message"],
                        format!("message store error: {DECODE}")
                    );
                }
            } else if fork {
                assert!(stdout.is_empty());
                assert_eq!(stderr.trim(), format!("error: {RECOVERY}"));
            } else {
                assert!(stderr.contains(DECODE));
                if format == "json" {
                    let events = parse_events(&stdout);
                    assert_eq!(first_session_id(&events).to_string(), id);
                    assert!(matches!(events.as_slice(), [
                        AgentEvent::SessionCreated { .. },
                        AgentEvent::Error { fatal: true, message, .. },
                        AgentEvent::TurnFinished { steps: 0, reason: TurnStopReason::Error, .. }
                    ] if message == &format!("message store error: {DECODE}")));
                } else {
                    assert!(stdout.is_empty());
                }
            }
            assert_eq!(server.request_count(), 0);
            assert_eq!(db.list_sessions().unwrap().len(), 1);
            let roles: (i64, String) = connection
                .query_row("SELECT count(*), min(role) FROM messages", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            assert_eq!(roles, (1, "PRIVATE_ROLE".into()));
        }
    }
    server.shutdown().await;
}
