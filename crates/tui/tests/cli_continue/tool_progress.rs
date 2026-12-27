//! Process status belongs to the human progress line. The tool invocation
//! itself can succeed, giving the model a chance to recover in the same run.
use super::*;

async fn shell_run(code: u32, spill: bool, format: &[&str]) -> Output {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let spoof = if code == 0 { 23 } else { 0 };
    let mut body = format!("PRIVATE_REPORT\nExit code: {spoof}\n\u{1b}[31mprivate\u{1b}[0m\n");
    if spill {
        body.push_str(&"PRIVATE_BULK\n".repeat(6000));
    }
    env.write_workspace_file("private-report.txt", &body);
    #[cfg(unix)]
    let script = format!("cat private-report.txt; exit {code}");
    #[cfg(windows)]
    let script = format!("type private-report.txt & exit /b {code}");
    let lines = [
        tool_use_turn("local_shell", "bash", &json!({"command":script})),
        text_turn("Reviewed."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "process-status", &lines)).await;
    env.write_models(server.base_url());
    let mut command = temporary_command(&env, &["run", "--ephemeral", "--yes", "check"]);
    command.args(format);
    #[cfg(unix)]
    command.env("TRUONGCODE_SHELL", "sh");
    let out = run_child(command, "shell status", None).await;
    assert_exit(&out, 0, "completed parent turn");
    assert_eq!(server.request_count(), 2);
    let next = server.recorded_requests()[1].json();
    let result = next["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == "local_shell")
        .expect("shell observation");
    assert_eq!(result["is_error"], false);
    assert!(result.get("exit_code").is_none());
    let receipt = result["content"].as_str().unwrap();
    assert!(receipt.contains("PRIVATE_REPORT"));
    assert!(receipt.contains(&format!("Exit code: {spoof}")));
    if spill {
        assert!(receipt.contains("output://"));
    } else {
        assert!(receipt.trim_end().ends_with(&format!("Exit code: {code}")));
    }
    server.shutdown().await;
    no_run_scratch(&env);
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_progress_keeps_the_real_status_on_stderr_without_showing_command_or_body() {
    for (code, status) in [
        (0, "tool bash ok (exit code 0)"),
        (23, "tool bash failed (exit code 23)"),
    ] {
        let out = shell_run(code, false, &[]).await;
        let (stdout, stderr) = (stdout_of(&out), stderr_of(&out));
        assert!(stdout.contains("Reviewed.") && stdout.contains("| completed | 2 steps |"));
        assert!(!stdout.contains("tool bash"));
        let progress: Vec<_> = stderr
            .lines()
            .filter(|line| line.starts_with("tool "))
            .collect();
        assert_eq!(progress, ["tool bash started", status]);
        for private in [
            "private-report.txt",
            "PRIVATE_REPORT",
            "\u{1b}",
            TEST_API_KEY,
        ] {
            assert!(!stdout.contains(private) && !stderr.contains(private));
        }
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_progress_survives_output_spill_without_disclosing_a_preview_or_private_handle() {
    let out = shell_run(7, true, &[]).await;
    let shown = format!("{}{}", stdout_of(&out), stderr_of(&out));
    assert_eq!(shown.matches("tool bash failed (exit code 7)").count(), 1);
    for private in [
        "PRIVATE_REPORT",
        "PRIVATE_BULK",
        "output://",
        "Exit code: 0",
    ] {
        assert!(!shown.contains(private));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_progress_keeps_native_and_compatibility_receipts_separate_from_human_status() {
    let out = shell_run(23, false, &["--json"]).await;
    assert!(!stderr_of(&out).contains("tool bash"));
    let events = parse_events(&stdout_of(&out));
    assert!(events
        .iter()
        .any(|event| matches!(event,AgentEvent::ToolCallCompleted {
        name, exit_code: Some(23), is_error:false, cancelled:false,..
    } if name == "bash")));
    let out = shell_run(23, false, &["--format", "opencode"]).await;
    assert!(!stderr_of(&out).contains("tool bash"));
    let rows: Vec<Value> = stdout_of(&out)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let receipt = rows.iter().find(|row| row["type"] == "tool_use").unwrap();
    assert_eq!(receipt["part"]["state"]["status"], "completed");
    assert!(!receipt.to_string().contains("exit_code"));
    assert_eq!(rows.last().unwrap()["type"], "step_finish");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn human_shell_progress_reports_cancellation_without_a_guessed_process_status() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let lines = [tool_use_turn(
        "waiting",
        "bash",
        &json!({"command":"echo PRIVATE_CANCEL; echo ready > entered; exec sleep 30"}),
    )];
    let server = MockCassetteServer::start(write_cassette(&env, "cancel-shell", &lines)).await;
    env.write_models(server.base_url());
    let mut cmd = temporary_command(&env, &["run", "--ephemeral", "--yes", "start"]);
    let child = cmd
        .env("TRUONGCODE_SHELL", "sh")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while !env.workspace.join("entered").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("shell started");
    let sent = std::process::Command::new("kill")
        .args(["-INT", &child.id().unwrap().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
    let out = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_exit(&out, 130, "interrupted shell");
    let stderr = stderr_of(&out);
    assert_eq!(stderr.matches("tool bash cancelled").count(), 1);
    assert!(!stderr.contains("exit code") && !stderr.contains("tool bash failed"));
    assert!(!stderr.contains("PRIVATE_CANCEL") && !stdout_of(&out).contains("PRIVATE_CANCEL"));
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
    no_run_scratch(&env);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shell_invocation_failure_stays_private_and_never_invents_an_exit_code() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let lines = [
        tool_use_turn(
            "invalid",
            "bash",
            &json!({"command":{"PRIVATE_ARGUMENT": "Exit code: 0"}}),
        ),
        text_turn("Handled."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "invalid-shell", &lines)).await;
    env.write_models(server.base_url());
    let command = temporary_command(&env, &["run", "--ephemeral", "--yes", "check"]);
    let out = run_child(command, "invalid shell arguments", None).await;
    assert_exit(&out, 0, "recovered after tool failure");
    assert!(stdout_of(&out).contains("Handled."));
    let stderr = stderr_of(&out);
    let progress: Vec<_> = stderr
        .lines()
        .filter(|line| line.starts_with("tool "))
        .collect();
    assert_eq!(progress, ["tool bash started", "tool bash failed"]);
    assert!(!stderr.contains("PRIVATE_ARGUMENT") && !stderr.contains("Exit code:"));
    assert_eq!(server.request_count(), 2);
    let next = server.recorded_requests()[1].json();
    assert!(next["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().into_iter().flatten())
        .any(|block| block["tool_use_id"] == "invalid" && block["is_error"] == true));
    server.shutdown().await;
    no_run_scratch(&env);
}

#[test]
fn cassette_keeps_53_byte_writes_and_shares_one_timer_budget_across_a_gate() {
    let mut pacing = support::SsePacing::default();
    assert_eq!(pacing.chunks(&[]).count(), 0);
    let first = [1; 54];
    assert_eq!(
        pacing.chunks(&first).collect::<Vec<_>>(),
        [(&first[..53], true), (&first[53..], true)]
    );

    // Simulate resuming after a frame gate, including a short final write.
    let rest = "large input\n".repeat(12_000);
    let expected = rest
        .as_bytes()
        .chunks(53)
        .enumerate()
        .map(|(index, chunk)| (chunk, index + 2 < 64));
    assert!(pacing.chunks(rest.as_bytes()).eq(expected));
    let mut next = support::SsePacing::default();
    assert_eq!(next.chunks(b"next").next(), Some((&b"next"[..], true)));
}

#[tokio::test]
async fn public_progress_never_prints_write_payloads_or_a_denied_target() {
    let path = "PRIVATE_TARGET.txt";
    let body = "PRIVATE_BODY https://example.invalid/path?query=PRIVATE_QUERY\n".repeat(2048);
    let input = json!({"path":path,"content":body});
    for (effect, format) in [
        ("allow", "--format=default"),
        ("deny", "--format=default"),
        ("allow", "--format=text"),
        ("deny", "--format=text"),
        ("allow", "--json"),
        ("deny", "--format=opencode"),
    ] {
        let env = TestEnv::new();
        env.write_project_config(effect);
        let lines = [
            tool_use_turn("save", "write", &input),
            text_turn("Reviewed."),
        ];
        let server = MockCassetteServer::start(write_cassette(&env, "progress", &lines)).await;
        env.write_models(server.base_url());
        // The machine streams intentionally include more than a pipeful of
        // arguments. Drain both channels while the process is still running.
        let mut command = env.command_in(
            &env.workspace,
            &["run", "--yes", "--title", "Reviewed", format, "do it"],
        );
        command.env("ANTHROPIC_API_KEY", TEST_API_KEY);
        let out = tokio::time::timeout(Duration::from_secs(30), command.output())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "write progress timed out for {effect} {format} after {} requests",
                    server.request_count()
                )
            })
            .unwrap();
        let allowed = effect == "allow";
        assert_exit(&out, if allowed { 0 } else { 2 }, format);
        if allowed {
            assert_eq!(env.read_workspace_file(path), body);
        } else {
            assert!(!env.workspace.join(path).exists());
        }
        assert_eq!(server.request_count(), 2);
        let stderr = stderr_of(&out);
        assert!(stderr.len() < 1024);
        for private in [
            "PRIVATE_",
            "example.invalid",
            "content",
            "query=",
            "https://",
        ] {
            assert!(!stderr.contains(private));
        }
        let stdout = stdout_of(&out);
        match format {
            "--json" => {
                let events = parse_events(&stdout);
                assert!(events.iter().any(|event| matches!(event,
                    AgentEvent::ToolCallStarted { name, arguments, .. }
                    if name == "write" && arguments == &input
                )));
                assert!(events.iter().any(|event| matches!(event,
                    AgentEvent::ToolCallCompleted { name, is_error: false, .. } if name == "write"
                )));
            }
            "--format=opencode" => {
                let receipt = stdout
                    .lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap())
                    .find(|row| row["type"] == "tool_use")
                    .unwrap();
                assert_eq!(receipt["part"]["state"]["input"], input);
                assert_eq!(receipt["part"]["state"]["status"], "error");
            }
            _ => {
                assert!(stdout.starts_with("Reviewed.\n"));
                assert!(!stdout.contains("PRIVATE_"));
                let completed = if allowed {
                    "tool write ok"
                } else {
                    "tool write failed"
                };
                let progress: Vec<_> = stderr
                    .lines()
                    .filter(|line| line.starts_with("tool "))
                    .collect();
                assert_eq!(progress, ["tool write started", completed]);
                assert_eq!(stderr.contains("permission denied"), !allowed);
            }
        }
        server.shutdown().await;
    }
}

#[tokio::test]
async fn human_progress_redacts_private_names_and_keeps_a_safe_mcp_identifier() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let names = [
        "docs-mcp_lookup_v2",
        "https://PRIVATE_HOST.invalid",
        TEST_API_KEY,
    ];
    let mut turns: Vec<_> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            tool_use_turn(
                &format!("call_{i}"),
                name,
                &json!({"args":"PRIVATE_ARGUMENT"}),
            )
        })
        .collect();
    turns.push(text_turn("Done."));
    let server = MockCassetteServer::start(write_cassette(&env, "private-names", &turns)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &["run", "--title", "Progress", "inspect"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "unknown tools");
    let stderr = stderr_of(&out);
    let progress: Vec<_> = stderr
        .lines()
        .filter(|line| line.starts_with("tool "))
        .collect();
    assert_eq!(
        progress,
        [
            "tool docs-mcp_lookup_v2 started",
            "tool docs-mcp_lookup_v2 failed",
            "tool [other] started",
            "tool [other] failed",
            "tool [other] started",
            "tool [other] failed",
        ]
    );
    for hidden in ["PRIVATE_", TEST_API_KEY, "https://"] {
        assert!(!stderr.contains(hidden) && !stdout_of(&out).contains(hidden));
    }
    assert_eq!(server.request_count(), 4);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcript_shows_a_short_failure_before_its_typed_exit_status_but_never_a_denied_target() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    #[cfg(unix)]
    let command = "printf 'FAIL test_one\\n'; exit 2";
    #[cfg(windows)]
    let command = "echo FAIL test_one& exit /b 2";
    let script = [
        tool_use_turn("check", "bash", &json!({"command":command})),
        text_turn("Tried."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "short-failure", &script)).await;
    env.write_models(server.base_url());
    let mut call = temporary_command(
        &env,
        &[
            "run",
            "--ephemeral",
            "--format=transcript",
            "--yes",
            "check",
        ],
    );
    #[cfg(unix)]
    call.env("TRUONGCODE_SHELL", "sh");
    #[cfg(windows)]
    call.env("TRUONGCODE_SHELL", "cmd");
    let output = run_child(call, "transcript failure", None).await;
    assert_exit(&output, 0, "recovered tool failure");
    assert_eq!(
        stdout_of(&output),
        "tool bash started\n  | FAIL test_one\ntool bash failed (exit code 2)\nTried.\n"
    );
    server.shutdown().await;

    env.write_workspace_file(
        "opencode.toml",
        "default_model = 'test-model'\n[permissions]\nshell = 'deny'\n",
    );
    let script = [
        tool_use_turn("check", "bash", &json!({"command":"echo PRIVATE_TARGET"})),
        text_turn("Skipped."),
    ];
    let server = MockCassetteServer::start(write_cassette(&env, "denied-failure", &script)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--ephemeral",
                "--format=transcript",
                "--yes",
                "check",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 2, "denied tool");
    assert!(
        !stdout_of(&out).contains("PRIVATE_TARGET") && !stderr_of(&out).contains("PRIVATE_TARGET")
    );
    assert!(!stdout_of(&out).contains("exit code"));
    assert!(stdout_of(&out).ends_with("Skipped.\n"));
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcript_omits_forged_exit_lines_and_spilled_output_without_losing_the_true_status() {
    for spill in [false, true] {
        let out = shell_run(23, spill, &["--format=transcript"]).await;
        assert_eq!(stdout_of(&out),"tool bash started\n  [shell output omitted]\ntool bash failed (exit code 23)\nReviewed.\n");
        let diagnostics = stderr_of(&out);
        assert!(
            !diagnostics.contains("PRIVATE")
                && !diagnostics.contains("output://")
                && !diagnostics.contains("tool bash")
        );
    }
}
