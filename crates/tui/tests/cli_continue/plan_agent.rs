use super::*;

fn assert_read_only(body: &serde_json::Value) {
    let tools = sorted_tool_names(body);
    assert!(tools.iter().any(|name| name == "read"), "{tools:?}");
    for mutation in [
        "write",
        "edit",
        "apply_patch",
        "bash",
        "bash_output",
        "bash_wait",
    ] {
        assert!(!tools.iter().any(|name| name == mutation), "{tools:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_agent_on_continue_switches_one_chat_and_clears_the_stored_primary() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_project_agent("author", "---\nmode: primary\n---\nAUTHOR_PRIVATE_MARKER\n");
    let begin = MockCassetteServer::start(one_text_cassette(&env, "start", "ready")).await;
    env.write_models(begin.base_url());
    let out = env
        .run_cli(
            &[
                "run", "first", "--agent", "author", "--title", "Selected", "--json",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "begin as custom primary");
    let id = first_session_id(&parse_events(&stdout_of(&out)));
    assert_eq!(
        env.repository().get_session_agent(id).unwrap().as_deref(),
        Some("author")
    );
    assert!(system_text(&begin.recorded_requests()[0].json()).contains("AUTHOR_PRIVATE_MARKER"));
    begin.shutdown().await;

    for args in [
        &[
            "run",
            "-c",
            "-m",
            CHEAP_MODEL,
            "--agent",
            "plan",
            "--yes",
            "--json",
            "again",
        ][..],
        &["run", "-c", "--json", "again later"],
    ] {
        let server = MockCassetteServer::start(one_text_cassette(&env, "resume", "plan")).await;
        env.write_models(server.base_url());
        let out = env.run_cli(args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 0, "continue in Plan");
        assert_eq!(first_session_id(&parse_events(&stdout_of(&out))), id);
        let body = server.recorded_requests()[0].json();
        assert_read_only(&body);
        assert_eq!(body["model"], CHEAP_MODEL);
        assert!(!system_text(&body).contains("AUTHOR_PRIVATE_MARKER"));
        let session = session_record(&env, id);
        assert_eq!(session.mode, AgentMode::Plan);
        assert_eq!(session.model_id, CHEAP_MODEL);
        assert_eq!(session.title, "Selected");
        assert_eq!(env.repository().list_sessions().unwrap().len(), 1);
        assert!(env.repository().get_session_agent(id).unwrap().is_none());
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_agent_uses_the_configured_mode_model_and_preserves_custom_instructions_read_only() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file(
        "opencode.toml",
        &format!("default_model = '{TEST_MODEL}'\n[agents.plan]\nmodel = '{CHEAP_MODEL}'\n"),
    );
    for custom in [false, true] {
        if custom {
            env.write_project_agent(
                "plan",
                "---\nmode: primary\nmodel: test-model\n---\nCUSTOM_PLAN_MARKER\n",
            );
        }
        let server = MockCassetteServer::start(one_text_cassette(&env, "plan", "thoughts")).await;
        env.write_models(server.base_url());
        let out = env
            .run_cli(
                &[
                    "run",
                    "look",
                    "--agent",
                    " plan ",
                    "--ephemeral",
                    "--yes",
                    "--json",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 0, "temporary plan");
        let body = server.recorded_requests()[0].json();
        assert_read_only(&body);
        assert_eq!(body["model"], if custom { TEST_MODEL } else { CHEAP_MODEL });
        assert_eq!(system_text(&body).contains("CUSTOM_PLAN_MARKER"), custom);
        assert!(!env.db_path().exists());
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_agent_rejects_writable_options_and_unavailable_files_before_startup() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "blocked", "unexpected")).await;
    env.write_models(server.base_url());
    for (extra, file, reason) in [
        (&["--mode", "build"][..], None, "--mode build"),
        (
            &["--worktree=mine"],
            None,
            "--worktree requires a new Build",
        ),
        (&[], Some("mode: subagent"), "is a subagent"),
        (&[], Some("disabled: true"), "unknown agent"),
        (&[], Some("mode: invalid"), "unknown agent"),
    ] {
        if let Some(field) = file {
            env.write_project_agent("plan", &format!("---\n{field}\n---\nPRIVATE_CONTENT"));
        }
        let mut args = vec!["run", "look", "--agent", "plan", "--json"];
        args.extend_from_slice(extra);
        let out = env.run_cli(&args, Some(TEST_API_KEY), None).await;
        assert_exit(&out, 1, reason);
        assert!(out.stdout.is_empty());
        let stderr = stderr_of(&out);
        assert!(
            stderr.contains(reason) && !stderr.contains("PRIVATE_CONTENT"),
            "{stderr}"
        );
        assert_eq!(server.request_count(), 0);
        assert!(!env.data_home.join("opencode-rs").exists());
        assert!(!env.state_home.join("opencode-rs").exists());
    }
    server.shutdown().await;
}
