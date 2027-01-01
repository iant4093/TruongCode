//! Real session selection and transcript decoding are distinct failure paths.
use super::*;

const RECOVERY: &str =
    "Cannot open local session history. Check the database and its SQLite files.";
const DECODE: &str = "Cannot read local chat history. Check the database and its SQLite files.";

#[tokio::test]
async fn resumed_private_names_and_skipped_service_failures_never_reach_the_terminal() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let service = "cli-hidden-service";
    let paths = opencode_integrations::config::ConfigPaths::from_roots(
        env.config_home.clone(),
        env.data_home.clone(),
        env.workspace.clone(),
    );
    paths
        .auth_store()
        .save_api_key("inactive", service)
        .unwrap();
    std::fs::write(&paths.global_config, format!(
        "[mcp.servers.{service}]\ntransport='stdio'\ncommand='truongcode-does-not-exist-private-path'\n"
    )).unwrap();
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "labels",
        &[
            text_turn("reply"),
            text_turn("reply"),
            text_turn("reply"),
            text_turn("reply"),
        ],
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    for (format, recorded) in [
        ("json", "PRIVATE_LINE\nMISSING\u{2028}NEXT"),
        ("text", "PRIVATE_LABEL\u{202e}SUFFIX"),
        ("opencode", TEST_API_KEY),
        ("default", "https://example.invalid/PRIVATE_ROUTE"),
    ] {
        let source = db
            .create_session(
                &NewSession::new(normalize_path(&env.workspace), recorded).with_title("Safe title"),
            )
            .unwrap();
        db.set_session_agent(source.id, Some(TEST_API_KEY)).unwrap();
        db.append_message(&Message::text(source.id, Role::User, "before", 1))
            .unwrap();
        db.append_message(&Message::text(source.id, Role::Assistant, "prior", 2))
            .unwrap();
        let id = source.id.to_string();
        let out = env
            .run_cli(
                &["run", "-s", &id, "--format", format, "again"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 0, "resume with a private fallback");
        let stderr = stderr_of(&out);
        let stdout = stdout_of(&out);
        for private in [
            TEST_API_KEY,
            service,
            "PRIVATE_",
            "truongcode-does-not-exist-private-path",
            "\u{2028}",
            "\u{202e}",
        ] {
            assert!(!stderr.contains(private) && !stdout.contains(private));
        }
        assert!(stderr.contains("was recorded with model `[hidden]`"));
        assert!(stderr.contains("was using agent `[hidden]`"));
        assert!(stderr.contains("MCP server `[hidden]` was skipped"));
        assert!(stderr.contains(&format!(
            "Continuing session {id} (build, {TEST_MODEL}, agent build)"
        )));
        if format == "json" {
            assert_eq!(first_session_id(&parse_events(&stdout)), source.id);
        } else if format == "opencode" {
            let rows: Vec<Value> = stdout
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert!(rows.iter().all(|row| row["sessionID"] == id));
            assert!(rows
                .iter()
                .any(|row| row["type"] == "text" && row["part"]["text"] == "reply"));
        } else {
            assert!(stdout.contains("reply"));
        }
        assert!(db.get_session_agent(source.id).unwrap().is_none());
        let after = session_record(&env, source.id);
        assert_eq!(after.model_id, TEST_MODEL);
        assert_eq!(after.title, source.title);
        assert_eq!(db.load_messages(source.id).unwrap().len(), 4);
    }
    assert_eq!(db.list_sessions().unwrap().len(), 4);
    assert_eq!(server.request_count(), 4);
    for request in server.recorded_requests() {
        let body = request.json();
        assert_eq!(body["model"], TEST_MODEL);
        assert_eq!(body["messages"][0]["content"][0]["text"], "before");
        assert_eq!(body["messages"][2]["content"][0]["text"], "again");
    }
    server.shutdown().await;
}

#[tokio::test]
async fn protected_aliases_stay_private_in_continuation_and_override_notices_without_rerouting() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "agent", "done")).await;
    env.write_models(server.base_url());
    let private_model = format!("model-{TEST_API_KEY}");
    let private_agent = format!("coach-{TEST_API_KEY}");
    let catalog = std::fs::read_to_string(&env.models_path).unwrap();
    std::fs::write(&env.models_path,format!("{catalog}\n[[models]]\nid='{private_model}'\nprovider='anthropic'\ncontext_window=100000\nmax_output=8192\n")).unwrap();
    env.write_project_agent(&private_agent, &format!("---\nmode: primary\nmodel: {CHEAP_MODEL}\ntools: read\n---\nCOACH_PRIVATE_INSTRUCTIONS"));
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), &private_model).with_title("Existing"),
        )
        .unwrap();
    db.set_session_agent(source.id, Some(&private_agent))
        .unwrap();
    let out = env
        .run_cli(
            &["run", "-c", "--model", &private_model, "again"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "private live labels");
    let stderr = stderr_of(&out);
    assert!(!stderr.contains(TEST_API_KEY) && !stdout_of(&out).contains(TEST_API_KEY));
    assert!(stderr.contains(&format!("agent `[hidden]` defines model `{CHEAP_MODEL}`, which takes precedence over --model `[hidden]`")));
    assert!(stderr.contains("(build, [hidden], agent [hidden])"));
    assert_eq!(
        db.get_session_agent(source.id).unwrap().as_ref(),
        Some(&private_agent)
    );
    assert_eq!(session_record(&env, source.id).model_id, private_model);
    assert_eq!(server.request_count(), 1);
    let body = server.recorded_requests()[0].json();
    assert_eq!(body["model"], CHEAP_MODEL);
    assert!(system_text(&body).contains("COACH_PRIVATE_INSTRUCTIONS"));
    server.shutdown().await;
}

#[tokio::test]
async fn invalid_agent_suggestions_hide_credentials_without_changing_exact_selection() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "agent", "done")).await;
    env.write_models(server.base_url());
    let paths = opencode_integrations::config::ConfigPaths::from_roots(
        env.config_home.clone(),
        env.data_home.clone(),
        env.workspace.clone(),
    );
    let inactive = "inactive-sample-608";
    paths
        .auth_store()
        .save_api_key("inactive", inactive)
        .unwrap();
    let active = format!("coach-{TEST_API_KEY}");
    let worker = format!("helper-{TEST_API_KEY}");
    env.write_project_agent(&active, "---\nmode: primary\n---\nEXACT_PRIVATE_COACH");
    env.write_global_agent(
        &format!("old-{inactive}"),
        "---\nmode: primary\n---\nOLD_BODY",
    );
    env.write_project_agent(&worker, "---\nmode: subagent\n---\nWORKER_ONLY");
    env.write_project_agent("guide", "---\nmode: primary\n---\nGUIDE_ONLY");
    for (name, format, reason) in [
        ("missing", "default", "unknown agent `missing`"),
        (inactive, "json", "unknown agent `[hidden]`"),
        (&worker, "text", "agent `[hidden]` is a subagent"),
        (
            "line\u{2028}PRIVATE_LINE",
            "text",
            "unknown agent `[hidden]`",
        ),
        (&worker, "opencode", "requested primary agent"),
    ] {
        let out = env
            .run_cli(
                &["run", "--format", format, "--agent", name, "hello"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, "private agent selection");
        for private in [
            TEST_API_KEY,
            inactive,
            "PRIVATE_LINE",
            "EXACT_PRIVATE_COACH",
            "WORKER_ONLY",
        ] {
            assert!(!stdout_of(&out).contains(private));
            assert!(!stderr_of(&out).contains(private));
        }
        if format == "opencode" {
            assert!(out.stderr.is_empty());
            let event: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(event["type"], "error");
            assert_eq!(event["sessionID"], "");
            assert!(event["error"]["message"].as_str().unwrap().contains(reason));
        } else {
            assert!(out.stdout.is_empty());
            let stderr = stderr_of(&out);
            assert!(stderr.contains(reason), "{stderr}");
            assert!(
                stderr.contains("(available primary agents: build, guide)"),
                "{stderr}"
            );
        }
        assert!(!env.db_path().exists());
        assert!(!env.state_home.join("opencode-rs").exists());
        assert_eq!(server.request_count(), 0);
    }
    let out = env
        .run_cli(
            &["run", "--agent", &active, "hello"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "matching private primary");
    assert!(!stdout_of(&out).contains(TEST_API_KEY));
    assert!(!stderr_of(&out).contains(TEST_API_KEY));
    assert_eq!(server.request_count(), 1);
    let body = server.recorded_requests()[0].json();
    assert!(system_text(&body).contains("EXACT_PRIVATE_COACH"));
    assert!(!system_text(&body).contains("GUIDE_ONLY"));
    let db = env.repository();
    let sessions = db.list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(db.get_session_agent(sessions[0].id).unwrap(), Some(active));
    server.shutdown().await;
}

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
async fn implicit_continuation_runs_only_the_healthy_workspace_parent_among_damaged_rows() {
    let (env, server, db, id) = fixture().await;
    let spec = NewSession::new(normalize_path(&env.workspace), TEST_MODEL);
    let older = db.create_session(&spec).unwrap();
    let archived = db.create_session(&spec).unwrap();
    db.set_session_archived(archived.id, true).unwrap();
    db.create_session(&spec.with_parent_id(Uuid::parse_str(&id).unwrap()))
        .unwrap();
    db.create_session(&NewSession::new("/foreign", TEST_MODEL))
        .unwrap();
    let sql = rusqlite::Connection::open(env.db_path()).unwrap();
    assert_eq!(
        sql.execute(
            "UPDATE sessions SET updated_at=CASE WHEN id=?1 THEN 1 ELSE 9223372036854775807 END,
         mode='PRIVATE_UNRELATED' WHERE id<>?2",
            [older.id.to_string(), id.clone()],
        )
        .unwrap(),
        4
    );
    let out = env
        .run_cli(
            &["run", "--continue", "next question", "--json"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "ignore unrelated damaged rows");
    assert_eq!(
        first_session_id(&parse_events(&stdout_of(&out))).to_string(),
        id
    );
    assert!(!stderr_of(&out).contains("PRIVATE_UNRELATED"));
    assert!(!stdout_of(&out).contains("PRIVATE_UNRELATED"));
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let body = requests[0].json()["messages"].to_string();
    assert!(body.contains("PRIVATE_BODY") && body.contains("next question"));
    assert!(!body.contains("PRIVATE_UNRELATED"));
    assert_eq!(
        sql.query_row(
            "SELECT count(*) FROM sessions WHERE mode='PRIVATE_UNRELATED'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        4
    );
    server.shutdown().await;
}

#[tokio::test]
async fn implicit_continuation_never_falls_back_from_a_damaged_newest_parent() {
    let (env, server, db, id) = fixture().await;
    let older = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    let sql = rusqlite::Connection::open(env.db_path()).unwrap();
    sql.execute(
        "UPDATE sessions SET updated_at=1 WHERE id=?1",
        [older.id.to_string()],
    )
    .unwrap();
    let untouched = db.get_session(older.id).unwrap().unwrap();
    for (mode, flag) in [("PRIVATE_MODE", 0), ("build", 123456789)] {
        sql.execute("UPDATE sessions SET mode=?1 WHERE id=?2", [mode, &id])
            .unwrap();
        sql.execute_batch("PRAGMA ignore_check_constraints=ON;")
            .unwrap();
        sql.execute(
            "INSERT OR REPLACE INTO session_archives(session_id,archived) VALUES (?1,?2)",
            rusqlite::params![&id, flag],
        )
        .unwrap();
        for options in [
            &["-c"][..],
            &["-c", "--json"],
            &["-c", "--fork", "--format=opencode"],
        ] {
            let args = [&["run", "PRIVATE_UNSENT"][..], options].concat();
            let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
            assert_exit(&out, 1, "invalid newest session");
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
                assert!(
                    !text.contains("PRIVATE") && !text.contains(&id) && !text.contains("123456789")
                );
            } else {
                assert!(out.stdout.is_empty());
                assert_eq!(stderr_of(&out).trim(), format!("error: {RECOVERY}"));
            }
            assert_eq!(server.request_count(), 0);
            assert!(!env.state_home.join("opencode-rs").exists());
        }
        assert_eq!(db.get_session(older.id).unwrap().unwrap(), untouched);
        assert_eq!(
            sql.query_row("SELECT count(*) FROM sessions", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            sql.query_row("SELECT count(*) FROM messages", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    server.shutdown().await;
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

#[tokio::test]
async fn resumed_checkpoint_sends_the_latest_summary_and_kept_turns_once() {
    let (env, server, db, raw) = fixture().await;
    let id = Uuid::parse_str(&raw).unwrap();
    set_title(&env, id, "Reviewed title");
    let early = Message::text(id, Role::Assistant, "PRIVATE_ANSWER", 2);
    let covered = Message::new(
        id,
        Role::User,
        vec![
            MessagePart::text("PRIVATE_EXCHANGE"),
            MessagePart::image("image/png", "A".repeat(512 * 1024), None),
        ],
        3,
    );
    let args = serde_json::json!({"todos":[{"content":"Verify the build","status":"in_progress","priority":"high"}]});
    let call = Message::new(
        id,
        Role::Assistant,
        vec![MessagePart::tool_call("tasks", "todowrite", args.clone())],
        4,
    );
    let done = Message::new(
        id,
        Role::Tool,
        vec![MessagePart::tool_result(
            "tasks",
            "todowrite",
            "done",
            false,
            false,
        )],
        5,
    );
    let request = Message::text(id, Role::User, "retain request A", 6);
    let response = Message::text(id, Role::Assistant, "retain response A", 7);
    // Both summaries were appended after turns which the latest summary
    // still retains. The old marker itself must never enter the new request.
    let old = Message::new(
        id,
        Role::User,
        vec![MessagePart::compaction("PRIVATE_PREVIOUS", early.id)],
        8,
    );
    let recent = Message::text(id, Role::User, "retain request B", 9);
    let answer = Message::text(id, Role::Assistant, "retain response B", 10);
    let summary = Message::new(
        id,
        Role::User,
        vec![MessagePart::compaction("newest checkpoint", done.id)],
        11,
    );
    for row in [
        &early, &covered, &call, &done, &request, &response, &old, &recent, &answer, &summary,
    ] {
        db.append_message(row).unwrap();
    }
    let before = db.load_messages(id).unwrap();
    let result = env
        .run_cli(
            &["run", "--session", &raw, "--json", "continue from here"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&result, 0, "resume two checkpoints");
    assert_eq!(first_session_id(&parse_events(&stdout_of(&result))), id);
    assert_eq!(server.request_count(), 1);
    let body = server.recorded_requests()[0].json();
    let sent = body["messages"].to_string();
    assert!(!sent.contains("PRIVATE_") && !sent.contains("base64") && sent.len() < 16384);
    let mut rest = sent.as_str();
    for snippet in [
        "newest checkpoint",
        "retain request A",
        "retain response A",
        "retain request B",
        "retain response B",
        "continue from here",
    ] {
        assert_eq!(sent.matches(snippet).count(), 1, "{snippet}");
        rest = rest.split_once(snippet).unwrap().1;
    }
    let full = db.load_messages(id).unwrap();
    assert_eq!(full.len(), before.len() + 2);
    assert_eq!(&full[..before.len()], before.as_slice());
    assert_eq!(
        opencode_core::agent::latest_todo_arguments(&full, id),
        Some(&args)
    );
    assert_eq!(db.get_session(id).unwrap().unwrap().title, "Reviewed title");
    server.shutdown().await;
}

#[tokio::test]
async fn resumed_checkpoint_skips_covered_payloads_but_rejects_a_damaged_retained_turn() {
    for hidden in [false, true] {
        let (env, server, db, raw) = fixture().await;
        let id = Uuid::parse_str(&raw).unwrap();
        set_title(&env, id, "Original");
        let old = Message::text(id, Role::Assistant, "covered", 2);
        let tail = Message::text(id, Role::User, "kept", 3);
        let reply = Message::text(id, Role::Assistant, "kept answer", 4);
        let marker = Message::new(
            id,
            Role::User,
            vec![MessagePart::compaction("summary for this chat", old.id)],
            5,
        );
        for row in [&old, &tail, &reply, &marker] {
            db.append_message(row).unwrap();
        }
        let broken = if hidden { old.id } else { reply.id };
        let sql = rusqlite::Connection::open(env.db_path()).unwrap();
        assert_eq!(
            sql.execute(
                "UPDATE message_parts SET payload_json='PRIVATE_DAMAGED' WHERE message_id=?1",
                [broken.to_string()]
            )
            .unwrap(),
            1
        );
        let out = env
            .run_cli(
                &["run", "-s", &raw, "--json", "resume"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert!(!stdout_of(&out).contains("PRIVATE") && !stderr_of(&out).contains("PRIVATE"));
        if hidden {
            assert_exit(&out, 0, "resume without loading a covered body");
            assert_eq!(server.request_count(), 1);
            let body = server.recorded_requests()[0].json();
            let sent = body["messages"].to_string();
            assert!(
                sent.contains("summary for this chat")
                    && sent.contains("kept answer")
                    && !sent.contains("PRIVATE")
            );
        } else {
            assert_exit(&out, 1, "refuse partial live history");
            assert_eq!(server.request_count(), 0);
            assert!(stderr_of(&out).contains(DECODE));
        }
        assert!(db.load_messages(id).is_err());
        assert_eq!(
            sql.query_row(
                "SELECT count(*) FROM messages WHERE session_id=?1",
                [raw],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            if hidden { 7 } else { 5 }
        );
        server.shutdown().await;
    }
}
