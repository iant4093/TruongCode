//! The exit policy applies only after the provider sees the actual refusal.
use super::*;

const REPLY: &str = "Skipped the edit.";

fn edit_cassette(env: &TestEnv, policy: &str, responses: &[String]) -> PathBuf {
    env.write_project_config(policy);
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let mut turns = phase1_tool_turn_lines();
    turns.truncate(2);
    turns.extend_from_slice(responses);
    write_cassette(env, "denial", &turns)
}

async fn denied_edit(flags: &[&str], responses: &[String], status: i32) -> Output {
    let env = TestEnv::new();
    let policy = if flags.contains(&"--yes") {
        "deny"
    } else {
        "ask"
    };
    let server = MockCassetteServer::start(edit_cassette(&env, policy, responses)).await;
    env.write_models(server.base_url());
    let mut args = vec!["run", FIRST_PROMPT];
    args.extend_from_slice(flags);
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        env.command_in(&env.workspace, &args)
            .env("ANTHROPIC_API_KEY", TEST_API_KEY)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_exit(&out, status, &args.join(" "));
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 2 + responses.len());
    let last = requests[2].json();
    let refusal = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|msg| msg["content"].as_array().into_iter().flatten())
        .find(|block| block["type"] == "tool_result" && block["tool_use_id"] == "toolu_e2e_edit")
        .expect("the provider needs the real denied edit result");
    assert_eq!(refusal["is_error"], true);
    assert!(refusal["content"].to_string().contains("permission denied"));
    server.shutdown().await;
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
    assert!(!env.workspace.join("answer.txt").exists());
    if flags.contains(&"--ephemeral") {
        assert!(!env.db_path().exists());
    } else {
        let db = env.repository();
        let sessions = db.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(db.list_snapshots(sessions[0].id).unwrap().is_empty());
    }
    assert_eq!(
        stderr_of(&out).contains("warning: permission denied"),
        status == 0
    );
    out
}

#[cfg(unix)]
#[tokio::test]
async fn cancelling_after_denial_before_a_reply_still_exits_130() {
    let env = TestEnv::new();
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, hold) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gates(
        edit_cassette(&env, "ask", &[text_turn(REPLY)]),
        vec![None, None, Some((arrived, hold))],
    )
    .await;
    env.write_models(server.base_url());
    let mut child = env
        .command_in(
            &env.workspace,
            &["run", FIRST_PROMPT, "--on-denial=continue", "--json"],
        )
        .env("ANTHROPIC_API_KEY", TEST_API_KEY)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Duration::from_secs(20);
    tokio::time::timeout(deadline, ready)
        .await
        .unwrap()
        .unwrap();
    assert!(server.recorded_requests()[2]
        .body
        .contains("permission denied"));
    assert!(child.try_wait().unwrap().is_none());
    assert!(std::process::Command::new("kill")
        .args(["-INT", &child.id().unwrap().to_string()])
        .status()
        .unwrap()
        .success());
    let out = tokio::time::timeout(deadline, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    drop(release);
    server.shutdown().await;
    assert_exit(&out, 130, "interrupted while waiting on denial feedback");
    assert!(matches!(
        parse_events(&stdout_of(&out)).last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        })
    ));
    assert!(!stdout_of(&out).contains(REPLY));
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
}

#[tokio::test]
async fn opencode_recovery_keeps_the_denial_and_only_the_opt_in_skips_the_terminal_error() {
    for (flags, code) in [
        (&["--format=opencode"][..], 2),
        (&["--format=opencode", "--on-denial", "continue"], 0),
        (
            &["--format=opencode", "--ephemeral", "--on-denial=continue"],
            0,
        ),
        (&["--format=opencode", "--yes", "--on-denial=continue"], 0),
    ] {
        let out = denied_edit(flags, &[text_turn(REPLY)], code).await;
        let rows: Vec<Value> = stdout_of(&out)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let mut expected = vec![
            "step_start",
            "tool_use",
            "step_finish",
            "step_start",
            "tool_use",
            "step_finish",
            "step_start",
            "text",
            "step_finish",
        ];
        if code != 0 {
            expected.push("error");
            assert_eq!(rows.last().unwrap()["error"]["type"], "permission");
        }
        assert_eq!(
            rows.iter()
                .map(|row| row["type"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(rows[4]["part"]["tool"], "edit");
        assert_eq!(rows[4]["part"]["state"]["status"], "error");
        assert!(rows[4]["part"]["state"]["error"]
            .as_str()
            .unwrap()
            .contains("permission denied"));
        assert_eq!(rows[7]["part"]["text"], REPLY);
        assert_eq!(rows[8]["part"]["reason"], "stop");
        assert!(stderr_of(&out).contains("permission denied"));
    }
}

#[tokio::test]
async fn permitted_edit_succeeds_even_when_the_answer_mentions_denial() {
    let env = TestEnv::new();
    let answer = "Review the phrase permission denied.";
    let server =
        MockCassetteServer::start(edit_cassette(&env, "allow", &[text_turn(answer)])).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &["run", FIRST_PROMPT, "--on-denial=continue", "--format=text"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "regular allowed edit");
    assert_eq!(stdout_of(&out), format!("{answer}\n"));
    assert!(!stderr_of(&out).contains("permission denied"));
    assert_eq!(env.read_workspace_file("greeting.txt"), EDITED_GREETING);
    server.shutdown().await;
}

#[tokio::test]
async fn recovered_native_and_human_replies_retain_the_failed_edit_receipt() {
    for flags in [
        &["--on-denial=continue", "--json"][..],
        &["--on-denial=continue"],
        &["--on-denial=continue", "--format=text"],
        &["--on-denial=continue", "--format=transcript"],
    ] {
        let out = denied_edit(flags, &[text_turn(REPLY)], 0).await;
        let (stdout, stderr) = (stdout_of(&out), stderr_of(&out));
        assert!(stderr.contains("--on-denial continue"));
        assert_eq!(stdout.matches(REPLY).count(), 1);
        if flags.contains(&"--json") {
            let events = parse_events(&stdout);
            assert!(events.iter().any(|e| matches!(e,
                AgentEvent::ToolCallCompleted {name, output, is_error:true, ..}
                    if name == "edit" && output.contains("permission denied"))));
            assert!(matches!(
                events.last(),
                Some(AgentEvent::TurnFinished {
                    steps: 3,
                    reason: TurnStopReason::Completed,
                    ..
                })
            ));
            continue;
        }
        if flags.contains(&"--format=text") {
            assert_eq!(stdout, format!("{REPLY}\n"));
        }
        let progress = if flags.contains(&"--format=transcript") {
            &stdout
        } else {
            &stderr
        };
        assert!(progress.contains("tool edit failed"));
        let summary = if flags.len() == 1 { &stdout } else { &stderr };
        assert!(
            summary.contains(" | completed | 3 steps") && summary.contains(" | permission denied")
        );
    }
}

#[tokio::test]
async fn a_denied_worker_reply_cannot_replace_the_parents_missing_answer() {
    let env = TestEnv::new();
    env.write_project_config("deny");
    env.write_workspace_file("greeting.txt", ORIGINAL_GREETING);
    let mut turns = vec![tool_use_turn(
        "delegate",
        "subagent",
        &json!({"agent":"general", "prompt":FIRST_PROMPT}),
    )];
    turns.extend(phase1_tool_turn_lines().into_iter().take(2));
    turns.push(text_turn("Finished child reply"));
    turns.push(text_turn("   "));
    let server = MockCassetteServer::start(write_cassette(&env, "worker-denial", &turns)).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "delegate",
                "--yes",
                "--max-steps=2",
                "--on-denial=continue",
                "--format=text",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 2, "the final parent reply must be present");
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 5);
    assert!(requests[3].body.contains("permission denied"));
    assert!(requests[4].body.contains("Finished child reply"));
    assert!(stdout_of(&out).trim().is_empty());
    assert!(stderr_of(&out).contains(" | max_steps | 2 steps"));
    assert!(stderr_of(&out).contains("error: permission denied"));
    assert_eq!(env.read_workspace_file("greeting.txt"), ORIGINAL_GREETING);
    server.shutdown().await;
}

#[tokio::test]
async fn recovered_reply_cannot_turn_a_partial_or_missing_answer_into_success() {
    let extra = tool_use_turn("another", "read", &json!({"path":"greeting.txt"}));
    let out = denied_edit(
        &["--on-denial=continue", "--max-steps=3", "--json"],
        &[extra],
        2,
    )
    .await;
    assert!(matches!(
        parse_events(&stdout_of(&out)).last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::MaxSteps,
            ..
        })
    ));
    // Ordinary blank answers prompt two recovery requests. A reply on
    // either attempt can complete the run. Three blanks are a provider error.
    let blank = text_turn("   ");
    let flags = ["--on-denial=continue", "--json"];
    let out = denied_edit(&flags, &[blank.clone(), text_turn(REPLY)], 0).await;
    assert!(matches!(
        parse_events(&stdout_of(&out)).last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            steps: 4,
            ..
        })
    ));
    assert_eq!(stdout_of(&out).matches(REPLY).count(), 1);
    let out = denied_edit(&flags, &[blank.clone(), blank.clone(), blank], 1).await;
    let events = parse_events(&stdout_of(&out));
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Error,
            steps: 5,
            ..
        })
    ));
    assert_eq!(events.iter().filter(|event| matches!(event, AgentEvent::SteerInjected {text, ..} if text.contains("No visible answer"))).count(), 2);
    assert!(stderr_of(&out).contains("no visible answer after two continuations"));

    let mut cut: Value = serde_json::from_str(&text_turn("unfinished answer")).unwrap();
    cut["sse_frames"].as_array_mut().unwrap().truncate(3);
    let out = denied_edit(
        &["--on-denial=continue", "--format=opencode"],
        &[cut.to_string()],
        1,
    )
    .await;
    let rows: Vec<Value> = stdout_of(&out)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(rows
        .iter()
        .any(|row| row["part"]["text"] == "unfinished answer"));
    assert_eq!(rows.last().unwrap()["error"]["type"], "provider");
}

#[tokio::test]
async fn continue_refuses_success_only_outputs_before_opening_paths_or_calling_the_provider() {
    let env = TestEnv::new();
    env.write_project_config("ask");
    let server = MockCassetteServer::start(one_text_cassette(&env, "unused", "unexpected")).await;
    env.write_models(server.base_url());
    for flag in ["--output-last-message", "-o", "--output-schema"] {
        let out = env
            .run_cli(
                &[
                    "run",
                    "x",
                    "--on-denial",
                    "continue",
                    flag,
                    "PRIVATE-MISSING",
                ],
                Some(TEST_API_KEY),
                None,
            )
            .await;
        assert_exit(&out, 1, flag);
        assert!(out.stdout.is_empty());
        let message = stderr_of(&out);
        assert!(message.contains("--on-denial continue") && !message.contains("PRIVATE-MISSING"));
        assert!(!env.workspace.join("PRIVATE-MISSING").exists());
        assert!(!env.db_path().exists());
        assert!(!env.state_home.join("opencode-rs/debug.log").exists());
        assert_eq!(server.request_count(), 0);
    }
    let invalid = env
        .run_cli(
            &[
                "run",
                "--format=opencode",
                "--on-denial=continue",
                "-o",
                "PRIVATE-MISSING",
                "x",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&invalid, 1, "conflicting OpenCode output options");
    assert!(invalid.stderr.is_empty());
    let row: Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(row["type"], "error");
    assert_eq!(row["sessionID"], "");
    assert!(row["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--on-denial continue"));
    assert!(!stdout_of(&invalid).contains("PRIVATE-MISSING"));
    assert!(!env.db_path().exists());
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;

    // Default and explicit fail still surface the refusal without writing a file.
    for flags in [
        &["-o", "answer.txt"][..],
        &["-o", "answer.txt", "--on-denial=fail"],
    ] {
        let out = denied_edit(flags, &[text_turn(REPLY)], 2).await;
        assert!(stderr_of(&out).contains("error: permission denied"));
    }
}

#[tokio::test]
async fn final_format_does_not_deliver_after_denial_or_conflicting_flags() {
    let out = denied_edit(&["--format=final", "--yes"], &[text_turn(REPLY)], 2).await;
    assert!(out.stdout.is_empty());
    assert!(!stderr_of(&out).contains(REPLY));
    assert!(stderr_of(&out).contains("permission denied"));
    // Clap rejects --json as a syntax error. Semantic conflicts follow
    // the same exit status and pre-startup checks as -o and --output-schema.
    for (conflict, code, diagnostic) in [
        ("--json", 2, "--json"),
        (
            "--on-denial=continue",
            1,
            "--on-denial continue cannot be used with --format final.",
        ),
    ] {
        let env = TestEnv::new();
        let out = env
            .run_cli(&["run", "--format=final", conflict, "x"], None, None)
            .await;
        assert_exit(&out, code, "incompatible output request");
        assert!(stderr_of(&out).contains(diagnostic));
        assert!(!env.state_home.join("opencode-rs/debug.log").exists());
        assert!(out.stdout.is_empty());
        assert!(stderr_of(&out).contains("--format"));
        assert!(!env.db_path().exists());
    }
}
