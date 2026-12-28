use super::*;

fn preference(env: &TestEnv, agent: &str) {
    let path = env.config_home.join("opencode-rs/config.toml");
    let settings = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, format!("default_agent = '{agent}'\n{settings}")).unwrap();
}

async fn turn(env: &TestEnv, flags: &[&str]) -> (Uuid, Value) {
    let server = MockCassetteServer::start(one_text_cassette(env, "preferred", "ready")).await;
    env.write_models(server.base_url());
    let mut args = vec!["run", "look", "--yes", "--json"];
    args.extend_from_slice(flags);
    let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
    assert_exit(&out, 0, &args.join(" "));
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    let body = server.recorded_requests()[0].json();
    server.shutdown().await;
    (id, body)
}

#[tokio::test]
async fn trusted_plan_stays_builtin_and_read_only_even_with_a_project_plan_file_and_yes() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    preference(&env, "plan");
    env.write_workspace_file(
        "opencode.toml",
        &format!("default_model = '{TEST_MODEL}'\n[agents.plan]\nmodel = '{CHEAP_MODEL}'\n"),
    );
    env.write_project_agent("plan", "---\nmode: primary\n---\nPROJECT_PLAN_MARKER\n");
    for flag in ["--ephemeral", "--archived"] {
        let (id, body) = turn(&env, &[flag]).await;
        assert!(!system_text(&body).contains("PROJECT_PLAN_MARKER"));
        assert_eq!(body["model"], CHEAP_MODEL);
        let tools = sorted_tool_names(&body);
        assert!(tools.iter().any(|name| name == "read"));
        for tool in ["write", "edit", "apply_patch", "bash"] {
            assert!(!tools.iter().any(|name| name == tool), "{tools:?}");
        }
        if flag == "--ephemeral" {
            assert!(!env.db_path().exists());
        } else {
            assert_eq!(session_record(&env, id).mode, AgentMode::Plan);
            assert!(env.repository().get_session_agent(id).unwrap().is_none());
            assert_eq!(
                env.repository().session_archives().unwrap().get(&id),
                Some(&true)
            );
        }
    }
    let (build, body) = turn(&env, &["--agent", "build"]).await;
    assert_eq!(session_record(&env, build).mode, AgentMode::Build);
    assert_eq!(body["model"], TEST_MODEL);
    let (plan, body) = turn(&env, &["--agent", "plan"]).await;
    assert_eq!(session_record(&env, plan).mode, AgentMode::Plan);
    assert!(system_text(&body).contains("PROJECT_PLAN_MARKER"));
}

#[tokio::test]
async fn preferred_primary_uses_normal_model_and_tool_selection_and_preserves_saved_chats() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_global_agent("coach",
        "---\nmode: primary\nmodel: test-cheap\ntools: read, glob\npermission:\n  edit: deny\n---\nPREFERRED_MARKER\n");
    preference(&env, "coach");
    let (_, ephemeral) = turn(&env, &["--ephemeral"]).await;
    assert!(system_text(&ephemeral).contains("PREFERRED_MARKER"));
    assert_eq!(ephemeral["model"], CHEAP_MODEL);
    assert!(!env.db_path().exists());
    let (custom, request) = turn(&env, &["--model", TEST_MODEL]).await;
    assert_eq!(request["model"], CHEAP_MODEL);
    assert_eq!(session_record(&env, custom).model_id, TEST_MODEL);
    assert!(system_text(&request).contains("PREFERRED_MARKER"));
    assert_eq!(sorted_tool_names(&request), ["glob", "read"]);
    assert_eq!(
        env.repository()
            .get_session_agent(custom)
            .unwrap()
            .as_deref(),
        Some("coach")
    );
    let (build, request) = turn(&env, &["--mode", "build"]).await;
    assert!(!system_text(&request).contains("PREFERRED_MARKER"));
    let parent = build.to_string();
    for flags in [&["-c"][..], &["-s", &parent, "--fork"]] {
        let (id, body) = turn(&env, flags).await;
        assert_eq!(id == build, flags == ["-c"]);
        assert!(!system_text(&body).contains("PREFERRED_MARKER"));
        assert_eq!(body["model"], TEST_MODEL);
        assert!(env.repository().get_session_agent(id).unwrap().is_none());
    }
    env.write_project_config("allow");
    preference(&env, "plan");
    env.repository().set_session_archived(custom, true).unwrap();
    let (resumed, body) = turn(&env, &["--session", &custom.to_string()]).await;
    assert_eq!(resumed, custom);
    assert_eq!(
        env.repository().session_archives().unwrap().get(&custom),
        Some(&true)
    );
    assert_eq!(session_record(&env, resumed).mode, AgentMode::Build);
    assert!(system_text(&body).contains("PREFERRED_MARKER"));
}

#[tokio::test]
async fn preferred_primary_fast_preflight_precedes_history_and_project_shadow_does_not_activate() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_global_agent(
        "coach",
        "---\nmode: primary\nmodel: test-cheap\n---\nGLOBAL_MARKER\n",
    );
    let server = MockCassetteServer::start(one_text_cassette(&env, "fast", "unused")).await;
    env.write_models(server.base_url());
    #[cfg(unix)]
    let marker = install_startup_marker(&env);
    preference(&env, "coach");
    let out = env
        .run_cli(
            &["run", "look", "--fast", "--model", TEST_MODEL],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 1, "fast with a primary model override");
    assert!(
        stderr_of(&out).contains("requires the selected model"),
        "{out:?}"
    );
    assert!(server.recorded_requests().is_empty());
    assert!(!env.db_path().exists());
    #[cfg(unix)]
    assert!(!marker.exists());
    server.shutdown().await;
    env.write_project_config("allow");
    preference(&env, "coach");
    env.write_project_agent("coach", "---\nmode: primary\n---\nPROJECT_MARKER\n");
    let (id, request) = turn(&env, &[]).await;
    assert!(env.repository().get_session_agent(id).unwrap().is_none());
    assert!(!system_text(&request).contains("PROJECT_MARKER"));
    assert!(!system_text(&request).contains("GLOBAL_MARKER"));
}

#[tokio::test]
async fn implicit_agent_rejects_private_names_and_models_before_writes_or_requests() {
    for (name, model) in [(TEST_API_KEY, TEST_MODEL), ("coach", TEST_API_KEY)] {
        let env = TestEnv::new();
        env.write_project_config("allow");
        env.write_global_agent(
            name,
            &format!("---\nmode: primary\nmodel: {model}\n---\nPRIVATE_MARKER\n"),
        );
        let server = MockCassetteServer::start(one_text_cassette(&env, "private", "unused")).await;
        env.write_models(server.base_url());
        #[cfg(unix)]
        let marker = install_startup_marker(&env);
        preference(&env, name);
        for (format, error) in [
            ("--json", "Cannot verify the default agent"),
            ("--format=opencode", "Check the requested primary agent"),
        ] {
            let out = env
                .run_cli(&["run", "look", format], Some(TEST_API_KEY), None)
                .await;
            assert_exit(&out, 1, format);
            let text = stdout_of(&out) + &stderr_of(&out);
            assert!(text.contains(error), "{text}");
            assert!(!text.contains(TEST_API_KEY) && !text.contains("PRIVATE_MARKER"));
            assert!(!env.db_path().exists());
            assert!(!env.state_home.join("opencode-rs").exists());
        }
        assert_eq!(server.request_count(), 0);
        #[cfg(unix)]
        assert!(!marker.exists());
        server.shutdown().await;
    }
}

#[tokio::test]
async fn implicit_primary_cannot_override_an_edit_denial_with_yes() {
    for effect in ["allow", "ask"] {
        let env = TestEnv::new();
        env.write_project_config("deny");
        env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
        preference(&env, "editor");
        env.write_global_agent(
            "editor",
            &format!("---\nmode: primary\npermission:\n  edit: {effect}\n---\nEDITOR_MARKER\n"),
        );
        let server =
            MockCassetteServer::start(write_cassette(&env, "deny", &phase1_tool_turn_lines()))
                .await;
        env.write_models(server.base_url());
        let out = env
            .run_cli(
                &["run", FIRST_PROMPT, "--yes", "--json"],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 2, effect);
        assert!(stderr_of(&out).contains("permission denied"));
        let id = first_session_id(&parse_events(&stdout_of(&out)));
        assert_eq!(session_record(&env, id).mode, AgentMode::Build);
        assert!(env.repository().get_session_agent(id).unwrap().is_none());
        assert!(!system_text(&server.recorded_requests()[0].json()).contains("EDITOR_MARKER"));
        assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
        server.shutdown().await;
    }
}

#[tokio::test]
async fn worktree_remains_a_build_request_and_rejects_explicit_plan_before_creation() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    preference(&env, "plan");
    let refused = env
        .run_cli(
            &["run", "look", "--worktree=blocked", "--mode", "plan"],
            None,
            None,
        )
        .await;
    assert_exit(&refused, 1, "explicit Plan checkout");
    assert!(stderr_of(&refused).contains("--worktree requires a new Build"));
    assert!(!env.db_path().exists());
    for args in [
        &["init", "-q"][..],
        &["add", "--", "opencode.toml"],
        &["commit", "-qm", "temporary test fixture"],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(&env.workspace)
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", env.root.path().join("absent"))
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let (id, body) = turn(&env, &["--worktree=checked"]).await;
    let record = session_record(&env, id);
    assert_ne!(record.workspace_path, normalize_path(&env.workspace));
    assert_eq!(record.mode, AgentMode::Build);
    assert!(sorted_tool_names(&body).iter().any(|name| name == "edit"));
}

#[tokio::test]
async fn rejected_initial_agent_is_atomic_private_and_never_announces_a_new_chat() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_global_agent("coach", "---\nmode: primary\n---\nPRIVATE_PRIMARY_PROMPT");
    preference(&env, "coach");
    let server = MockCassetteServer::start(one_text_cassette(&env, "primary", "unused")).await;
    env.write_models(server.base_url());
    let db = env.repository();
    // Also prohibit compensating deletes. Only an atomic create can
    // leave the original history intact on a failed profile write.
    rusqlite::Connection::open(env.db_path())
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse_selection BEFORE INSERT ON session_agents
         BEGIN SELECT RAISE(ABORT, 'PRIVATE_SELECTION_FAILURE'); END;
         CREATE TRIGGER refuse_cleanup BEFORE DELETE ON sessions
         BEGIN SELECT RAISE(ABORT, 'PRIVATE_CLEANUP_FAILURE'); END;",
        )
        .unwrap();
    for switches in [
        &["--json"][..],
        &["--agent", "coach"],
        &["--format=opencode"],
    ] {
        let mut args = vec!["run", "--title", "PRIVATE_TITLE"];
        args.extend_from_slice(switches);
        args.push("PRIVATE_QUESTION");
        let output = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&output, 1, "rejected creation");
        let stdout = stdout_of(&output);
        let stderr = stderr_of(&output);
        assert!(!stdout.contains("PRIVATE_") && !stderr.contains("PRIVATE_"));
        if switches.contains(&"--format=opencode") {
            let event: Value = serde_json::from_str(&stdout).unwrap();
            assert_eq!(event["type"], "error");
            assert!(stdout.contains("The local session database is unavailable."));
            assert!(stderr.is_empty());
        } else {
            assert!(stdout.is_empty());
            assert!(stderr.contains("Cannot open local session history."));
        }
        assert!(db.list_sessions().unwrap().is_empty());
        assert!(server.recorded_requests().is_empty());
    }
    server.shutdown().await;
}
