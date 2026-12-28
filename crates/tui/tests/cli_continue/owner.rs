//! Interleaving a second local client with real startup and prompt delivery.
use super::*;
use tokio::net::{TcpListener, TcpStream};

async fn pending(listener: TcpListener) -> TcpStream {
    tokio::time::timeout(Duration::from_secs(12), async {
        let (mut stream, _) = listener.accept().await.unwrap();
        support::read_request(&mut stream).await.unwrap().unwrap();
        stream
    })
    .await
    .expect("CLI reached the controlled startup boundary")
}

async fn respond(mut stream: TcpStream) {
    stream
        .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum Change {
    Move,
    Replace,
    Mode,
    SavedAgent,
    Archive,
    ArchiveFork,
    UnarchiveFork,
    Delete,
}

#[tokio::test]
async fn run_startup_refuses_to_publish_or_update_a_changed_chat_in_either_stream() {
    for format in ["opencode", "json"] {
        for change in [
            Change::Move,
            Change::Replace,
            Change::Mode,
            Change::SavedAgent,
            Change::Archive,
            Change::ArchiveFork,
            Change::UnarchiveFork,
            Change::Delete,
        ] {
            let env = TestEnv::new();
            let server =
                MockCassetteServer::start(one_text_cassette(&env, "selection", "unused")).await;
            env.write_models(server.base_url());
            env.write_project_config("deny");
            let db = env.repository();
            let source = db
                .create_session(
                    &NewSession::new(normalize_path(&env.workspace), TEST_MODEL)
                        .with_title("Original"),
                )
                .unwrap();
            let id = source.id.to_string();

            // A global MCP fixture that declines the connection gives the
            // other client a deterministic window after review, before launch.
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            std::fs::write(
                env.config_home.join("opencode-rs/config.toml"),
                format!("[mcp.servers.gate]\ntransport='streamable_http'\nurl='http://{addr}/gate'\noauth=false\n"),
            ).unwrap();
            let mut args = vec!["run", "PRIVATE_PROMPT", "--format", format];
            match change {
                Change::Move => args.extend(["--session", &id, "--mode", "plan"]),
                Change::Replace => args.extend(["-c", "-m", CHEAP_MODEL]),
                Change::SavedAgent => args.extend(["-s", &id, "--agent", "build"]),
                Change::ArchiveFork => args.extend(["-c", "--fork"]),
                Change::UnarchiveFork => {
                    db.set_session_archived(source.id, true).unwrap();
                    args.extend(["-s", &id, "--fork"]);
                }
                Change::Mode | Change::Archive | Change::Delete => args.push("-c"),
            }
            let launch = env.run_cli(&args, Some(TEST_API_KEY), None);
            let alter = async {
                let control = pending(listener).await;
                match change {
                    Change::Move => {
                        db.move_session_to_workspace(
                            source.id,
                            normalize_path(&env.other_workspace),
                        )
                        .unwrap();
                        db.update_session_title(source.id, "PRIVATE_MOVED_TITLE")
                            .unwrap();
                        db.update_session_model(source.id, "PRIVATE_MOVED_MODEL")
                            .unwrap();
                    }
                    Change::Replace => {
                        let conn = rusqlite::Connection::open(env.db_path()).unwrap();
                        assert_eq!(conn.execute(
                            "UPDATE sessions SET title='PRIVATE_REPLACEMENT',created_at=created_at+1 WHERE id=?1",
                            [&id],
                        ).unwrap(), 1);
                    }
                    Change::Mode => {
                        db.update_session_mode(source.id, AgentMode::Plan).unwrap();
                    }
                    Change::SavedAgent => {
                        db.set_session_agent(source.id, Some("PRIVATE_CHANGED"))
                            .unwrap();
                    }
                    Change::Archive | Change::ArchiveFork => {
                        db.set_session_archived(source.id, true).unwrap()
                    }
                    Change::UnarchiveFork => db.set_session_archived(source.id, false).unwrap(),
                    Change::Delete => assert!(db.delete_session(source.id).unwrap()),
                }
                let before = db.list_sessions().unwrap();
                let agent = db.get_session_agent(source.id).unwrap();
                let archive = db.session_archives().unwrap();
                respond(control).await;
                (before, agent, archive)
            };
            let (out, (before, agent, archive)) = tokio::join!(launch, alter);
            assert_exit(&out, 1, "stale launch");
            assert_eq!(server.request_count(), 0, "{change:?}");
            assert_eq!(db.list_sessions().unwrap(), before, "{change:?}");
            assert_eq!(db.get_session_agent(source.id).unwrap(), agent);
            assert_eq!(db.session_archives().unwrap(), archive);
            if !before.is_empty() {
                assert!(db.load_messages(source.id).unwrap().is_empty());
            }
            let stdout = stdout_of(&out);
            let stderr = stderr_of(&out);
            assert!(!stderr.contains("Continuing session"));
            for value in [&id, "PRIVATE_", &normalize_path(&env.other_workspace)] {
                assert!(!stdout.contains(value) && !stderr.contains(value));
            }
            if format == "opencode" {
                let event: Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(event["type"], "error");
                assert_eq!(event["sessionID"], "");
            } else {
                assert!(stdout.is_empty());
                assert!(stderr.contains("changed during startup"));
            }
            server.shutdown().await;
        }
    }
}

#[tokio::test]
async fn run_explicit_archive_choice_supports_both_resume_and_fork_without_unarchiving() {
    for fork in [false, true] {
        let env = TestEnv::new();
        let server = MockCassetteServer::start(one_text_cassette(&env, "archived", "Ready")).await;
        env.write_models(server.base_url());
        env.write_project_config("deny");
        let db = env.repository();
        let source = db
            .create_session(
                &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Selected"),
            )
            .unwrap();
        db.set_session_archived(source.id, true).unwrap();
        let id = source.id.to_string();
        let mut args = vec![
            "run",
            "Proceed",
            "-s",
            &id,
            "--mode",
            "plan",
            "-m",
            CHEAP_MODEL,
            "--format",
            "opencode",
        ];
        if fork {
            args.push("--fork");
        }
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 0, "confirmed archive selection");
        let events: Vec<Value> = stdout_of(&out)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let target = Uuid::parse_str(events[0]["sessionID"].as_str().unwrap()).unwrap();
        assert_eq!(target != source.id, fork);
        assert!(events
            .iter()
            .all(|event| event["sessionID"] == target.to_string() && event["type"] != "error"));
        let row = db.get_session(target).unwrap().unwrap();
        assert_eq!(row.mode, AgentMode::Plan);
        assert_eq!(row.model_id, CHEAP_MODEL);
        assert_eq!(db.load_messages(target).unwrap().len(), 2);
        assert_eq!(db.session_archives().unwrap().get(&source.id), Some(&true));
        if fork {
            assert_eq!(db.get_session(source.id).unwrap().unwrap(), source);
            assert!(db.load_messages(source.id).unwrap().is_empty());
        }
        assert_eq!(server.request_count(), 1);
        server.shutdown().await;
    }
}

#[tokio::test]
async fn run_failure_after_prompt_acceptance_never_restores_a_moved_chats_old_mode() {
    for format in ["opencode", "json"] {
        let env = TestEnv::new();
        env.write_project_config("deny");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        env.write_models(&format!("http://{}", listener.local_addr().unwrap()));
        let db = env.repository();
        let source = db
            .create_session(
                &NewSession::new(normalize_path(&env.workspace), TEST_MODEL).with_title("Before"),
            )
            .unwrap();
        let args = ["run", "Review", "-c", "--format", format];
        let launch = env.run_cli(&args, Some(TEST_API_KEY), None);
        let move_while_running = async {
            let provider = pending(listener).await;
            assert_eq!(db.load_messages(source.id).unwrap().len(), 1);
            db.move_session_to_workspace(source.id, normalize_path(&env.other_workspace))
                .unwrap();
            let moved = db.update_session_mode(source.id, AgentMode::Plan).unwrap();
            respond(provider).await;
            moved
        };
        let (out, moved) = tokio::join!(launch, move_while_running);
        assert_exit(&out, 1, "provider failed after accepting the prompt");
        assert_eq!(db.get_session(source.id).unwrap().unwrap(), moved);
        assert_eq!(db.load_messages(source.id).unwrap().len(), 1);
        if format == "opencode" {
            let event: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(event["type"], "error");
            assert_eq!(event["sessionID"], source.id.to_string());
        } else {
            assert_eq!(first_session_id(&parse_events(&stdout_of(&out))), source.id);
        }
    }
}
