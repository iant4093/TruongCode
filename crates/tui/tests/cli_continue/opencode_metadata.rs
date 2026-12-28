use super::*;

async fn opencode_metadata_turn(
    env: &TestEnv,
    flags: &[&str],
    stdin: Option<&str>,
    answer: &str,
) -> Uuid {
    let args = [&["run", "--format", "opencode"][..], flags].concat();
    let output = env.run_cli(&args, Some(TEST_API_KEY), stdin).await;
    assert!(!stdout_of(&output).contains("IGNORED_PRIVATE_TITLE"));
    assert!(!stderr_of(&output).contains("IGNORED_PRIVATE_TITLE"));
    assert_exit(&output, 0, "OpenCode-format run");
    let events: Vec<Value> = stdout_of(&output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let session: Uuid = events[0]["sessionID"].as_str().unwrap().parse().unwrap();
    assert!(events
        .iter()
        .all(|row| row["sessionID"] == json!(session) && row["type"] != "error"));
    assert_eq!(
        events.iter().find(|row| row["type"] == "text").unwrap()["part"]["text"],
        answer
    );
    session
}

#[tokio::test]
async fn opencode_continue_ignores_creation_flags_but_switches_the_exact_parent_to_plan() {
    let env = TestEnv::new();
    let direct = MockCassetteServer::start(one_text_cassette(&env, "old", "unused")).await;
    let bridge = MockCassetteServer::start(one_text_cassette(&env, "new", "planned")).await;
    run_model_routes(&env, direct.base_url(), bridge.base_url());
    env.write_project_agent("author", "---\nmode: primary\n---\nOLD_PRIVATE_BODY");
    let db = env.repository();
    let project = normalize_path(&env.workspace);
    let source = db
        .create_session(&NewSession::new(&project, TEST_MODEL).with_title("Original"))
        .unwrap();
    db.set_session_agent(source.id, Some("author")).unwrap();
    db.set_session_archived(source.id, false).unwrap();
    db.append_message(&Message::text(source.id, Role::User, "earlier", 1))
        .unwrap();
    db.append_message(&Message::text(source.id, Role::Assistant, "received", 2))
        .unwrap();
    let child = db
        .create_session(
            &NewSession::new(&project, TEST_MODEL)
                .with_parent_id(source.id)
                .with_title("Child"),
        )
        .unwrap();
    let archives = db.session_archives().unwrap();
    let resumed = opencode_metadata_turn(
        &env,
        &[
            "-c",
            "-m",
            "bridge/family/submodel#high",
            "--agent",
            "plan",
            "--title",
            "IGNORED_PRIVATE_TITLE",
            "--archived",
            "again",
        ],
        None,
        "planned",
    )
    .await;
    assert_eq!(resumed, source.id);
    let parent = session_record(&env, source.id);
    assert_eq!(parent.title, "Original");
    assert_eq!(parent.mode, AgentMode::Plan);
    assert_eq!(parent.model_id, "family/submodel");
    assert!(db.get_session_agent(source.id).unwrap().is_none());
    assert_eq!(db.session_archives().unwrap(), archives);
    assert_eq!(db.load_messages(parent.id).unwrap().len(), 4);
    assert_eq!(session_record(&env, child.id), child);
    assert_eq!(db.list_sessions().unwrap().len(), 2);
    assert_eq!(direct.request_count(), 0);
    assert_eq!(bridge.request_count(), 1);
    let body = bridge.recorded_requests()[0].json();
    assert_eq!(body["model"], "family/submodel");
    assert_eq!(body["thinking"]["budget_tokens"], 8192);
    assert_eq!(body["messages"][0]["content"][0]["text"], "earlier");
    assert_eq!(body["messages"][2]["content"][0]["text"], "again");
    let tools = sorted_tool_names(&body);
    assert!(tools.iter().any(|name| name == "read"));
    assert!(!tools
        .iter()
        .any(|name| matches!(name.as_str(), "write" | "edit" | "bash")));
    assert!(!body.to_string().contains("IGNORED_PRIVATE_TITLE"));
    assert!(!system_text(&body).contains("OLD_PRIVATE_BODY"));
    bridge.shutdown().await;
    direct.shutdown().await;
}

#[tokio::test]
async fn opencode_metadata_is_applied_to_new_chats_and_forks_only() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "metadata",
        &[
            text_turn("created"),
            text_turn("copied"),
            text_turn("resumed"),
            text_turn("continued"),
        ],
    ))
    .await;
    env.write_models(server.base_url());
    let db = env.repository();
    let parent = opencode_metadata_turn(
        &env,
        &[
            "--log-level=none",
            "--title",
            "Saved",
            "--archived",
            "first",
        ],
        None,
        "created",
    )
    .await;
    let id = parent.to_string();
    let before = session_record(&env, parent);
    assert_eq!(before.title, "Saved");
    assert_eq!(db.session_archives().unwrap().get(&parent), Some(&true));
    let branch = opencode_metadata_turn(
        &env,
        &[
            "--log-level=none",
            "--session",
            &id,
            "--fork",
            "--title",
            "Copy",
            "--archived",
            "fork",
        ],
        None,
        "copied",
    )
    .await;
    assert_ne!(parent, branch);
    let fork = session_record(&env, branch);
    assert_eq!(fork.title, "Copy");
    let archives = db.session_archives().unwrap();
    assert_eq!(archives, [(parent, true), (branch, true)].into());
    assert_eq!(session_record(&env, parent), before);
    // --title="" normally derives a title from positional words. This
    // ignored option must not inspect input or suppress explicit logging.
    let log = env.state_home.join("opencode-rs/debug.log");
    assert!(!log.exists());
    let stdin = opencode_metadata_turn(
        &env,
        &["-s", &id, "--log-level=debug", "--title=", "--stdin"],
        Some("from input"),
        "resumed",
    )
    .await;
    assert_eq!(stdin, parent);
    assert!(log.is_file());
    let resume = opencode_metadata_turn(
        &env,
        &[
            "--session",
            &id,
            "--archived",
            "again",
            "--",
            "--title",
            "words",
            "--archived",
        ],
        None,
        "continued",
    )
    .await;
    assert_eq!(resume, parent);
    assert_eq!(session_record(&env, parent).title, "Saved");
    assert_eq!(session_record(&env, branch), fork);
    assert_eq!(db.session_archives().unwrap(), archives);
    assert_eq!(db.load_messages(parent).unwrap().len(), 6);
    assert_eq!(db.load_messages(branch).unwrap().len(), 4);
    assert_eq!(server.request_count(), 4);
    let last = server.recorded_requests()[3].json();
    assert_eq!(
        last["messages"][4]["content"][0]["text"],
        "again --title words --archived"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn opencode_metadata_exceptions_keep_other_conflicts_and_native_errors_strict() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unused", "unused")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    let source = db
        .create_session(
            &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Original"),
        )
        .unwrap();
    for format in ["default", "text", "transcript", "json"] {
        for flag in ["--title=PRIVATE_NAME", "--archived"] {
            let out = env
                .run_cli(
                    &["run", "-c", "--format", format, flag, "again"],
                    Some(TEST_API_KEY),
                    None,
                )
                .await;
            assert_exit(&out, 1, "native continuation");
            assert!(out.stdout.is_empty());
            assert!(stderr_of(&out).contains("only applies to new sessions"));
            assert!(!stderr_of(&out).contains("PRIVATE_NAME"));
        }
    }
    let missing = Uuid::new_v4().to_string();
    for (flags, stage) in [
        (
            &["-c", "--agent", "plan", "--mode", "build"][..],
            "run options",
        ),
        (&["-c", "-m", "PRIVATE_MISSING_MODEL"], "selected model"),
        (&["-c", "--fork", "--title=bad\nname"], "session title"),
        (
            &["--session", &missing, "--title=PRIVATE_NAME"],
            "requested session",
        ),
    ] {
        let args = [
            &["run", "--format=opencode", "--archived", "again"][..],
            flags,
        ]
        .concat();
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "OpenCode invalid request");
        let event: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(event["type"], "error");
        assert_eq!(event["sessionID"], "");
        assert!(event["error"]["message"].as_str().unwrap().contains(stage));
        assert!(!stdout_of(&out).contains("PRIVATE_MISSING_MODEL"));
        assert!(!stdout_of(&out).contains("PRIVATE_NAME") && !stdout_of(&out).contains(&missing));
        assert!(out.stderr.is_empty());
    }
    let flags = [
        "run",
        "--ephemeral",
        "--format=opencode",
        "-c",
        "--title=other",
        "--archived",
        "again",
    ];
    let out = env.run_cli(&flags, Some(TEST_API_KEY), None).await;
    assert_exit(&out, 2, "ephemeral conflict");
    assert!(out.stdout.is_empty() && stderr_of(&out).contains("--ephemeral"));
    let help = env.run_cli(&["run", "--help"], None, None).await;
    assert_exit(&help, 0, "run help");
    let text = stdout_of(&help)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for name in ["--title", "--archived"] {
        assert!(text.contains(&format!(
            "With --format opencode, resuming without --fork ignores {name}."
        )));
    }
    assert!(db.load_messages(source.id).unwrap().is_empty());
    assert_eq!(db.list_sessions().unwrap(), [source]);
    assert!(db.session_archives().unwrap().is_empty());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn opencode_pre_history_failure_identifies_the_parent_once_and_retries_without_the_unsaved_prompt(
) {
    for resume in [true, false] {
        let env = TestEnv::new();
        let server =
            MockCassetteServer::start(one_text_cassette(&env, "recovery", "recovered")).await;
        env.write_models(server.base_url());
        env.write_project_config("ask");
        let db = env.repository();
        let project = normalize_path(&env.workspace);
        let source = db
            .create_session(&NewSession::new(&project, TEST_MODEL).with_title("Existing"))
            .unwrap();
        db.append_message(&Message::text(source.id, Role::User, "prior question", 1))
            .unwrap();
        db.append_message(&Message::text(
            source.id,
            Role::Assistant,
            "prior answer",
            2,
        ))
        .unwrap();
        let before = db.load_messages(source.id).unwrap();
        let conn = rusqlite::Connection::open(env.db_path()).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER refuse_first_write BEFORE INSERT ON messages
             WHEN NEW.role = 'user' BEGIN SELECT RAISE(ABORT, 'PRIVATE_STORAGE_DETAIL'); END;",
        )
        .unwrap();
        let source_id = source.id.to_string();
        let mut args = vec!["run", "--format=opencode", "-o", "unsaved-answer.txt"];
        if resume {
            args.extend(["--session", &source_id]);
        }
        args.push("unsaved prompt");
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, "message rejected before provider");
        let rows: Vec<Value> = stdout_of(&out)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["type"], "error");
        assert!(row["timestamp"].as_i64().is_some_and(|t| t > 0));
        let parent: Uuid = row["sessionID"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap_or_else(|err| panic!("expected parent for resume={resume}, {err}: {row}"));
        assert_eq!(parent == source.id, resume);
        assert_eq!(
            db.list_sessions().unwrap().len(),
            if resume { 1 } else { 2 }
        );
        assert_eq!(db.load_messages(source.id).unwrap(), before);
        if !resume {
            assert!(db.load_messages(parent).unwrap().is_empty());
        }
        assert_eq!(server.request_count(), 0);
        assert!(!env.workspace.join("unsaved-answer.txt").exists());
        assert_eq!(
            row["error"],
            json!({"type":"unknown","message":"The local session history could not be read or saved."})
        );
        for stream in [stdout_of(&out), stderr_of(&out)] {
            assert!(!stream.contains("PRIVATE_STORAGE_DETAIL"));
            assert!(!stream.contains("unsaved prompt"));
        }

        conn.execute_batch("DROP TRIGGER refuse_first_write;")
            .unwrap();
        let retry = opencode_metadata_turn(
            &env,
            &["--session", &parent.to_string(), "retry now"],
            None,
            "recovered",
        )
        .await;
        assert_eq!(retry, parent);
        assert_eq!(server.request_count(), 1);
        let request = server.recorded_requests()[0].json();
        assert!(!request.to_string().contains("unsaved prompt"));
        assert_eq!(request.to_string().contains("prior question"), resume);
        let history = db.load_messages(parent).unwrap();
        let first = if resume { before.len() } else { 0 };
        assert_eq!(history.len(), first + 2);
        assert_eq!(message_text(&history[first]), "retry now");
        assert_eq!(message_text(&history[first + 1]), "recovered");
        server.shutdown().await;
    }
}

#[tokio::test]
async fn refused_user_message_is_private_on_the_native_bus_and_in_text_mode() {
    let env = TestEnv::new();
    let server = MockCassetteServer::start(one_text_cassette(&env, "refused", "unused")).await;
    env.write_models(server.base_url());
    env.write_project_config("ask");
    let db = env.repository();
    let parent = db
        .create_session(&NewSession::new(normalize_path(&env.workspace), TEST_MODEL))
        .unwrap();
    let id = parent.id.to_string();
    rusqlite::Connection::open(env.db_path())
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse_user BEFORE INSERT ON messages
         WHEN NEW.role='user' BEGIN SELECT RAISE(ABORT, 'PRIVATE_WRITE_REFUSAL'); END;",
        )
        .unwrap();
    for format in ["json", "text"] {
        let out = env
            .run_cli(
                &["run", "--session", &id, "--format", format, "refused"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, format);
        let stdout = stdout_of(&out);
        let stderr = stderr_of(&out);
        for value in ["PRIVATE_WRITE_REFUSAL", "sqlite error", TEST_API_KEY] {
            assert!(!stdout.contains(value) && !stderr.contains(value));
        }
        let safe = "The local session history could not be read or saved.";
        assert!(stderr.contains(safe), "{stderr}");
        if format == "json" {
            let events = parse_events(&stdout);
            assert!(
                matches!(events.as_slice(), [
                AgentEvent::SessionCreated{..},
                AgentEvent::Error{session_id:Some(owner),fatal:true,message},
                AgentEvent::TurnFinished{session_id,steps:0,reason:TurnStopReason::Error}
            ] if *owner==parent.id && *session_id==parent.id && message==&format!("message store error: {safe}")),
                "{stdout}"
            );
        }
        assert_eq!(server.request_count(), 0);
        assert!(db.load_messages(parent.id).unwrap().is_empty());
    }
    server.shutdown().await;
}
