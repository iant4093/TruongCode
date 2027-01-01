//! Coordinate the actual shell and CLI using a file gate. A timed sleep
//! alone can't establish whether the CLI stayed alive for a real result.
use super::*;
use tokio::io::AsyncBufReadExt;

#[cfg(windows)]
const SHELL: &str = "powershell";
#[cfg(windows)]
const COMMAND: &str = r#"if ($env:ANTHROPIC_API_KEY) { exit 9 }; while (-not (Test-Path -LiteralPath release.txt)) { Start-Sleep -Milliseconds 50 }; Get-Content -LiteralPath release.txt"#;
#[cfg(unix)]
const SHELL: &str = "sh";
#[cfg(unix)]
const COMMAND: &str = r#"test -z "$ANTHROPIC_API_KEY" || exit 9
echo $$ > job.pid
while [ ! -f release.txt ]; do sleep 0.05; done
cat release.txt"#;

async fn fixture(
    limit: u32,
    wait: &str,
    format: &str,
) -> (TestEnv, MockCassetteServer, tokio::process::Child) {
    fixture_with_timeout(limit, wait, format, None).await
}

async fn fixture_with_timeout(
    limit: u32,
    wait: &str,
    format: &str,
    timeout: Option<u32>,
) -> (TestEnv, MockCassetteServer, tokio::process::Child) {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let mut lines = vec![tool_use_turn(
        "bg",
        "bash",
        &json!({"command":COMMAND,"background":true}),
    )];
    if limit > 2 {
        lines.push(text_turn("In progress."));
    }
    lines.push(text_turn("Final answer."));
    let server = MockCassetteServer::start(write_cassette(&env, "foreground", &lines)).await;
    env.write_models(server.base_url());
    let mut cmd = temporary_command(
        &env,
        &[
            "run",
            "--ephemeral",
            "--yes",
            wait,
            "--max-steps",
            &limit.to_string(),
            "-o",
            "answer.txt",
            "run this job",
        ],
    );
    match format {
        "opencode" => {
            cmd.args(["--format", "opencode"]);
        }
        "json" => {
            cmd.arg("--json");
        }
        "human" => (),
        _ => panic!("unexpected format"),
    };
    if let Some(seconds) = timeout {
        cmd.arg(format!("--timeout={seconds}"));
    }
    let child = cmd
        .env("TRUONGCODE_SHELL", SHELL)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    (env, server, child)
}

pub(super) async fn through_wait<R: tokio::io::AsyncRead + Unpin>(
    input: &mut R,
    human: bool,
) -> Vec<u8> {
    let mut reader = tokio::io::BufReader::new(input);
    let mut data = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let start = data.len();
            let n = reader.read_until(b'\n', &mut data).await.unwrap();
            assert!(
                n > 0 && data.len() < 128 * 1024,
                "missing wait: {}",
                String::from_utf8_lossy(&data)
            );
            let line = std::str::from_utf8(&data[start..]).unwrap();
            let found = if human {
                line.trim() == "waiting for 1 background job"
            } else {
                serde_json::from_str::<Value>(line).unwrap()["type"] == "background_wait"
            };
            if found {
                break;
            }
        }
    })
    .await
    .expect("foreground wait was never reported");
    data.extend_from_slice(reader.buffer());
    data
}

pub(super) fn rows(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_for_jobs_streams_before_release_and_saves_only_the_followup() {
    for (format, limit) in [("json", 2), ("opencode", 3), ("human", 3)] {
        let (env, server, mut child) = fixture(limit, "--wait-for-jobs=30", format).await;
        let prefix = if format == "human" {
            through_wait(child.stderr.as_mut().unwrap(), true).await
        } else {
            through_wait(child.stdout.as_mut().unwrap(), false).await
        };
        assert_eq!(server.request_count(), limit as usize - 1);
        assert!(!env.workspace.join("answer.txt").exists());
        env.write_workspace_file("release.txt", "from-the-shell-only");
        let mut out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        if format == "human" {
            out.stderr.splice(..0, prefix);
        } else {
            out.stdout.splice(..0, prefix);
        }
        assert_exit(&out, 0, format);
        assert_eq!(
            env.read_workspace_file("answer.txt").trim_end(),
            "Final answer."
        );
        assert_eq!(server.request_count(), limit as usize);
        let requests = server.recorded_requests();
        let body = &requests.last().unwrap().body;
        assert_eq!(body.matches("from-the-shell-only").count(), 1, "{body}");
        assert_eq!(body.matches("run this job").count(), 1);
        let text = stdout_of(&out);
        match format {
            "json" => {
                let events = parse_events(&text);
                let id = first_session_id(&events);
                let waits: Vec<_> = events
                    .iter()
                    .filter_map(|e| match e {
                        AgentEvent::BackgroundWait {
                            session_id,
                            shell_ids,
                            worker_ids,
                        } => {
                            assert_eq!(*session_id, id);
                            assert!(worker_ids.is_empty());
                            Some(shell_ids)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(waits.len(), 1);
                assert_eq!(waits[0].len(), 1);
                assert!(waits[0][0].starts_with("sh_"));
                assert!(matches!(
                    events.last(),
                    Some(AgentEvent::TurnFinished {
                        steps: 2,
                        reason: TurnStopReason::Completed,
                        ..
                    })
                ));
            }
            "opencode" => {
                let events = rows(&text);
                let kinds: Vec<_> = events
                    .iter()
                    .map(|event| event["type"].as_str().unwrap())
                    .collect();
                assert_eq!(
                    kinds,
                    [
                        "step_start",
                        "tool_use",
                        "step_finish",
                        "step_start",
                        "text",
                        "step_finish",
                        "background_wait",
                        "step_start",
                        "text",
                        "step_finish"
                    ]
                );
                let wait = &events[6];
                assert_eq!(wait["sessionID"], events[0]["sessionID"]);
                assert_eq!(wait["jobs"].as_array().unwrap().len(), 1);
                let job = &wait["jobs"][0];
                assert_eq!(job.as_object().unwrap().len(), 2);
                assert!(job["id"].as_str().unwrap().starts_with("sh_"));
                assert_eq!(job["kind"], "shell");
                assert_eq!(events[8]["part"]["text"], "Final answer.");
            }
            _ => {
                let (answers, summary) = text.split_once("\nsession ").unwrap();
                assert_eq!(answers, "In progress.\nFinal answer.\n");
                let (session, details) = summary.split_once(" | ").unwrap();
                assert!(Uuid::parse_str(session).is_ok());
                assert_eq!(
                    details,
                    "completed | 3 steps | 72 in / 26 out tokens | $0.000124\n"
                );
                assert_eq!(
                    stderr_of(&out)
                        .matches("waiting for 1 background job")
                        .count(),
                    1
                );
            }
        }
        assert!(!env.db_path().exists());
        no_run_scratch(&env);
        server.shutdown().await;
    }
}

// Subagent cleanup used to kill the process after its first answer.
// No foreground --wait-for-jobs flag is needed for finite worker jobs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_settles_its_own_supervised_shell_before_reporting_to_the_parent() {
    for yielded in [true, false] {
        let env = TestEnv::new();
        env.write_project_config("allow");
        let mut command = json!({"command":COMMAND,"timeout_ms":30_000});
        if yielded {
            command["yield_ms"] = json!(1);
        } else {
            command["background"] = json!(true);
        }
        let turns = [
            tool_use_turn(
                "delegate",
                "subagent",
                &json!({"agent":"general","prompt":"Inspect the job","background":false}),
            ),
            tool_use_turn("job", "bash", &command),
            text_turn("PROVISIONAL_WORKER_ANSWER"),
            text_turn("FINAL_WORKER_ANSWER"),
            text_turn("FINAL_PARENT_ANSWER"),
        ];
        let server = MockCassetteServer::start(write_cassette(&env, "worker-shell", &turns)).await;
        env.write_models(server.base_url());
        let mut child = temporary_command(
            &env,
            &[
                "run",
                "--ephemeral",
                "--yes",
                "--json",
                "-o",
                "answer.txt",
                "Ask a worker to verify",
            ],
        )
        .env("TRUONGCODE_SHELL", SHELL)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
        let prefix = through_wait(child.stdout.as_mut().unwrap(), false).await;
        assert_eq!(server.request_count(), 3);
        assert!(!env.workspace.join("answer.txt").exists());
        env.write_workspace_file("release.txt", "PRIVATE_JOB_RESULT");
        let mut output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        output.stdout.splice(..0, prefix);
        assert_exit(&output, 0, "worker shell");
        assert_eq!(
            env.read_workspace_file("answer.txt").trim_end(),
            "FINAL_PARENT_ANSWER"
        );
        let events = parse_events(&stdout_of(&output));
        let parent = first_session_id(&events);
        let children: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::SessionCreated {
                    parent_id: Some(id),
                    session_id,
                    ..
                } if *id == parent => Some(*session_id),
                _ => None,
            })
            .collect();
        assert_eq!(children.len(), 1);
        let waits: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::BackgroundWait {
                    session_id,
                    shell_ids,
                    worker_ids,
                } => {
                    assert_eq!(*session_id, children[0]);
                    assert!(worker_ids.is_empty());
                    assert_eq!(shell_ids.len(), 1);
                    Some(shell_ids[0].as_str())
                }
                _ => None,
            })
            .collect();
        assert_eq!(waits.len(), 1);
        assert!(waits[0].starts_with("sh_"));
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 5);
        let child_request = &requests[3].body;
        assert_eq!(child_request.matches("PRIVATE_JOB_RESULT").count(), 1);
        assert_eq!(child_request.matches("Inspect the job").count(), 1);
        assert!(child_request.contains(waits[0]));
        let parent_request = &requests[4].body;
        assert_eq!(parent_request.matches("FINAL_WORKER_ANSWER").count(), 1);
        for private in ["PRIVATE_JOB_RESULT", "PROVISIONAL_WORKER_ANSWER", waits[0]] {
            assert!(
                !parent_request.contains(private),
                "worker details reached parent: {private}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_timeout_emits_one_failure_and_keeps_provisional_text_out_of_answer_file() {
    let (env, server, mut child) = fixture(3, "--wait-for-jobs=1", "opencode").await;
    let prefix = through_wait(child.stdout.as_mut().unwrap(), false).await;
    let mut out = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    out.stdout.splice(..0, prefix);
    assert_exit(&out, 1, "background wait timed out");
    assert_eq!(server.request_count(), 2);
    let events = rows(&stdout_of(&out));
    assert_eq!(events.iter().filter(|e| e["type"] == "error").count(), 1);
    let error = events.last().unwrap();
    assert_eq!(error["type"], "error");
    assert_eq!(error["sessionID"], events[0]["sessionID"]);
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("Timed out waiting for this run's background jobs"));
    assert!(!env.workspace.join("answer.txt").exists());
    no_run_scratch(&env);
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_interrupt_drains_events_and_shuts_down_the_supervised_shell() {
    verify_interrupt(None).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_timeout_preserves_an_earlier_interrupt_during_job_wait() {
    verify_interrupt(Some(60)).await;
}

#[cfg(unix)]
async fn verify_interrupt(timeout: Option<u32>) {
    for (signal, status) in [("-INT", 130), ("-TERM", 143)] {
        let (env, server, mut child) =
            fixture_with_timeout(3, "--wait-for-jobs", "json", timeout).await;
        let prefix = through_wait(child.stdout.as_mut().unwrap(), false).await;
        let pid = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(pid) = std::fs::read_to_string(env.workspace.join("job.pid"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("shell running in private workspace");
        assert!(pid > 1);
        let live = || {
            std::process::Command::new("kill")
                .args(["-0", &pid.to_string()])
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(live());
        let sent = std::process::Command::new("kill")
            .args([signal, &child.id().unwrap().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
        let mut out = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        out.stdout.splice(..0, prefix);
        assert_exit(&out, status, "interrupted foreground wait");
        assert!(!stderr_of(&out).contains("Run timed out"));
        assert_eq!(server.request_count(), 2);
        let events = parse_events(&stdout_of(&out));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::TurnFinished { .. }))
                .count(),
            1
        );
        assert!(matches!(
            events.last(),
            Some(AgentEvent::TurnFinished {
                steps: 2,
                reason: TurnStopReason::Cancelled,
                ..
            })
        ));
        assert!(!live(), "supervised job survived CLI interruption");
        assert!(!env.workspace.join("answer.txt").exists());
        no_run_scratch(&env);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_timeout_during_job_wait_drains_the_terminal_event_and_reaps_the_job() {
    let seconds = if cfg!(windows) { 8 } else { 3 };
    let (env, server, child) =
        fixture_with_timeout(3, "--wait-for-jobs=60", "json", Some(seconds)).await;
    let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_exit(&out, 124, "turn deadline is shorter than the job wait");
    let events = parse_events(&stdout_of(&out));
    assert!(stdout_of(&out)
        .lines()
        .any(|line| serde_json::from_str::<Value>(line).unwrap()["type"] == "background_wait"));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::TurnFinished { .. }))
            .count(),
        1
    );
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            steps: 2,
            reason: TurnStopReason::Cancelled,
            ..
        })
    ));
    assert_eq!(server.request_count(), 2);
    assert!(!env.workspace.join("answer.txt").exists());
    #[cfg(unix)]
    {
        let pid = env
            .read_workspace_file("job.pid")
            .trim()
            .parse::<u32>()
            .unwrap();
        assert!(pid > 1);
        assert!(!std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success());
    }
    no_run_scratch(&env);
    server.shutdown().await;
}
