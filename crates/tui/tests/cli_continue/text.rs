use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_format_sends_read_progress_to_stderr_and_preserves_exact_answer_boundaries() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    env.write_workspace_file("private.txt", "private body");
    let answer = "  First line\nSecond 文\n";
    let script = [
        tool_use_turn("reader", "read", &json!({"path":"private.txt"})),
        text_turn(answer),
        text_turn("next"),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "text-format", &script)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--format",
                "text",
                "--output-last-message",
                "answer.txt",
                "read once",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "answer text");
    assert_eq!(stdout_of(&out), answer);
    assert_eq!(env.read_workspace_file("answer.txt"), answer);
    let progress = stderr_of(&out);
    assert!(progress.contains("tool read started") && progress.contains("tool read ok"));
    assert!(progress.contains("| completed | 2 steps |") && progress.contains("out tokens | $"));
    for hidden in ["private.txt", "private body", "read once", "Second 文"] {
        assert!(!progress.contains(hidden));
    }
    let legacy = env
        .run_cli(
            &["run", "--format", "default", "next answer"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&legacy, 0, "legacy default");
    assert!(stdout_of(&legacy).starts_with("next\n\nsession "));
    assert!(!stderr_of(&legacy).contains("| completed |"));
    assert_eq!(server.request_count(), 3);
    server.shutdown().await;
}

#[tokio::test]
async fn text_format_conflicts_with_json_before_creating_a_session() {
    let env = TestEnv::new();
    let out = env
        .run_cli(&["run", "--format=text", "--json", "x"], None, None)
        .await;
    assert_exit(&out, 2, "one output format");
    assert!(out.stdout.is_empty());
    let message = stderr_of(&out);
    assert!(message.contains("--json") && message.contains("--format"));
    assert!(!env.db_path().exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_format_retains_usage_and_an_explicit_answer_after_a_reader_closes() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "text-pipe",
        &[text_turn("kept"), text_turn("also kept")],
    ))
    .await;
    env.write_models(server.base_url());
    for save in [false, true] {
        let mut command =
            temporary_command(&env, &["run", "--ephemeral", "--format=text", "hello"]);
        if save {
            command.args(["-o", "answer.txt"]);
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take().unwrap());
        let out = tokio::time::timeout(Duration::from_secs(20), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_exit(&out, 0, "closed text reader");
        let progress = stderr_of(&out);
        assert!(!progress.contains("Broken pipe") && !progress.contains("kept"));
        assert!(progress.contains("| completed | 1 steps | 24 in / 7 out tokens | $0.000038"));
        assert_eq!(env.workspace.join("answer.txt").exists(), save);
        no_run_scratch(&env);
    }
    assert_eq!(env.read_workspace_file("answer.txt"), "also kept");
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_format_only_publishes_a_validated_structured_answer_once() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let schema = json!({"type":"object","properties":{"n":{"type":"integer"}},"required":["n"],"additionalProperties":false});
    env.write_workspace_file("shape.json", &schema.to_string());
    let valid = r#"{"n":7.0}"#;
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "text-schema",
        &[text_turn(valid), text_turn(r#"{"n":"PRIVATE_INVALID"}"#)],
    ))
    .await;
    env.write_models(server.base_url());
    let run = || {
        temporary_command(
            &env,
            &[
                "run",
                "--ephemeral",
                "--format=text",
                "--output-schema",
                "shape.json",
                "answer once",
            ],
        )
    };
    let first = run_child(run(), "valid schema", None).await;
    assert_exit(&first, 0, "valid structured text");
    assert_eq!(stdout_of(&first), format!("{valid}\n"));
    assert_eq!(stderr_of(&first).matches("| completed |").count(), 1);
    let second = run_child(run(), "invalid schema", None).await;
    assert_exit(&second, 1, "invalid structured text");
    assert!(second.stdout.is_empty());
    let stderr = stderr_of(&second);
    assert!(
        stderr.contains("Invalid structured answer")
            && !stderr.contains("PRIVATE_INVALID")
            && !stderr.contains("| completed |")
    );
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}
