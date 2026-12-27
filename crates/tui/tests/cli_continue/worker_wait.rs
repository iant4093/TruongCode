//! Hold the child and the resumed parent independently. Request order across
//! concurrent providers cannot be used to assign cassette responses.
use super::foreground_wait::{rows, through_wait};
use super::*;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::oneshot;

const START: &str = "Started the worker.";
const REPORT: &str = "PRIVATE_WORKER_FINDING";
const FOLLOWUP: &str = "Report handled.";
const ERROR: &str = "stream ended before message_stop";

fn route_worker(env: &TestEnv, parent: &str, worker: &str) {
    env.write_models(parent);
    let mut catalog: toml::Value =
        toml::from_str(&std::fs::read_to_string(&env.models_path).unwrap()).unwrap();
    let provider = &mut catalog["providers"][1];
    provider["id"] = "worker".into();
    provider["kind"] = "anthropic".into();
    provider["api_key_env"] = "ANTHROPIC_API_KEY".into();
    provider["base_url"] = worker.into();
    assert_eq!(catalog["models"][1]["id"].as_str(), Some(CHEAP_MODEL));
    catalog["models"][1]["provider"] = "worker".into();
    std::fs::write(&env.models_path, toml::to_string(&catalog).unwrap()).unwrap();
}

fn check_native(env: &TestEnv, stdout: &str, fails: bool) {
    let events = parse_events(stdout);
    let parent = first_session_id(&events);
    let mut worker = None;
    let mut order = Vec::new();
    let mut parent_steps = 0;
    let mut worker_steps = 0;
    for event in &events {
        let id = event_session_id(event);
        match event {
            AgentEvent::SessionCreated {
                parent_id: Some(owner),
                model_id,
                ..
            } => {
                assert_eq!(*owner, parent);
                assert_ne!(id, Some(parent));
                assert_eq!(model_id, CHEAP_MODEL);
                assert!(worker.replace(id.unwrap()).is_none());
            }
            AgentEvent::TextDelta { delta, .. } => {
                let expected = if delta == REPORT {
                    worker
                } else {
                    Some(parent)
                };
                assert_eq!(id, expected);
                order.push(delta.as_str());
            }
            AgentEvent::StepFinished { .. } if id == Some(parent) => parent_steps += 1,
            AgentEvent::StepFinished { .. } => {
                assert_eq!(id, worker);
                worker_steps += 1;
            }
            AgentEvent::BackgroundWait {
                worker_ids,
                shell_ids,
                ..
            } => {
                assert_eq!(id, Some(parent));
                assert!(shell_ids.is_empty());
                assert_eq!(worker_ids, &[worker.unwrap()]);
                assert_eq!(parent_steps, 2);
                order.push("waiting");
            }
            AgentEvent::TurnFinished { steps, reason, .. } if id != Some(parent) => {
                assert_eq!(id, worker);
                assert_eq!((*steps, *reason), (1, TurnStopReason::Completed));
                order.push("worker finished");
            }
            AgentEvent::SteerInjected { text, .. } => {
                assert_eq!(id, Some(parent));
                assert_eq!(text.matches(REPORT).count(), 1);
                order.push("report delivered");
            }
            AgentEvent::Error { message, fatal, .. } => {
                assert_eq!(id, Some(parent));
                assert!(*fatal && message.contains(ERROR));
                order.push("fatal error");
            }
            AgentEvent::TurnFinished { .. } => order.push("parent finished"),
            _ => {}
        }
    }
    assert_eq!(worker_steps, 1);
    assert_eq!(parent_steps, if fails { 2 } else { 3 });
    let mut expected = vec![
        START,
        "waiting",
        REPORT,
        "worker finished",
        "report delivered",
        FOLLOWUP,
    ];
    if fails {
        expected.push("fatal error");
    }
    expected.push("parent finished");
    assert_eq!(order, expected);
    let reason = if fails {
        TurnStopReason::Error
    } else {
        TurnStopReason::Completed
    };
    assert_eq!(
        events.last(),
        Some(&AgentEvent::TurnFinished {
            session_id: parent,
            steps: 3,
            reason
        })
    );
    check_history(env, parent, worker.unwrap());
}

// JSON runs retain history. A completed child and a failed continuation
// must both remain attached to the original conversation.
fn check_history(env: &TestEnv, parent: Uuid, worker: Uuid) {
    assert!(env.db_path().is_file());
    let repo = env.repository();
    let sessions = repo.list_sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    for session in &sessions {
        assert_eq!(session.workspace_path, normalize_path(&env.workspace));
        if session.id == parent {
            assert_eq!(session.parent_id, None);
        } else {
            assert_eq!(session.id, worker);
            assert_eq!(session.parent_id, Some(parent));
        }
    }
    let history = repo.load_messages(parent).unwrap();
    assert_eq!(
        history
            .iter()
            .filter(|m| message_text(m).contains(REPORT))
            .count(),
        1
    );
    assert_eq!(message_text(history.last().unwrap()), FOLLOWUP);
    assert_eq!(
        message_text(repo.load_messages(worker).unwrap().last().unwrap()),
        REPORT
    );
}

fn check_opencode(stdout: &str, fails: bool) {
    let events = rows(stdout);
    let types: Vec<_> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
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
            if fails { "error" } else { "step_finish" }
        ]
    );
    assert!(events
        .iter()
        .all(|e| e["sessionID"] == events[0]["sessionID"]));
    assert_eq!(events[4]["part"]["text"], START);
    assert_eq!(events[5]["part"]["reason"], "stop");
    let jobs = events[6]["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1);
    let id = Uuid::parse_str(jobs[0]["id"].as_str().unwrap()).unwrap();
    let parent = Uuid::parse_str(events[0]["sessionID"].as_str().unwrap()).unwrap();
    assert_ne!(id, parent);
    assert_eq!(jobs[0], json!({"kind":"subagent","id":id}));
    assert_eq!(events[8]["part"]["text"], FOLLOWUP);
    assert_eq!(
        events[8]["part"]["messageID"],
        events[7]["part"]["messageID"]
    );
    assert_ne!(
        events[8]["part"]["messageID"],
        events[4]["part"]["messageID"]
    );
    if fails {
        assert_eq!(events[9]["error"]["type"], "provider");
        assert!(events[9]["error"]["message"]
            .as_str()
            .unwrap()
            .contains(ERROR));
    } else {
        assert_eq!(events[9]["part"]["reason"], "stop");
    }
}

async fn through_continuation(
    child: &mut tokio::process::Child,
    format: &str,
    prefix: &mut Vec<u8>,
) -> Vec<u8> {
    let mut answer = Vec::new();
    if format == "text" {
        let current = format!("{START}\n{FOLLOWUP}");
        answer.resize(current.len(), 0);
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut answer)
            .await
            .unwrap();
        assert_eq!(answer, current.as_bytes());
    } else {
        // Native JSON emits the live parent delta. OpenCode buffers a whole
        // text part but already opens its next step before the provider ends.
        let mut reader = BufReader::new(child.stdout.as_mut().unwrap());
        loop {
            let start = prefix.len();
            let n = reader.read_until(b'\n', prefix).await.unwrap();
            assert!(n > 0 && prefix.len() < 128 * 1024);
            let row: Value = serde_json::from_slice(&prefix[start..]).unwrap();
            if row["delta"] == FOLLOWUP || (format == "opencode" && row["type"] == "step_start") {
                break;
            }
        }
        prefix.extend_from_slice(reader.buffer());
    }
    answer
}

async fn run(format: &str, fails: bool) {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let (worker_started, pending) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    let worker = MockCassetteServer::start_with_gate(
        one_text_cassette(&env, "worker", REPORT),
        Some((worker_started, hold)),
    )
    .await;
    let (streamed, delta) = oneshot::channel();
    let (finish, after_delta) = oneshot::channel();
    let mut last: Value = serde_json::from_str(&text_turn(FOLLOWUP)).unwrap();
    if fails {
        // A complete content block, then EOF instead of message_delta/message_stop.
        last["sse_frames"].as_array_mut().unwrap().truncate(4);
    }
    let parent = MockCassetteServer::start_with_frame_gates(
        write_cassette(
            &env,
            "parent",
            &[
                tool_use_turn(
                    "delegate",
                    "subagent",
                    &json!({
                        "agent":"explore","thread":"scan","background":true,"notify_parent":true,
                        "prompt":"Inspect the workspace."
                    }),
                ),
                text_turn(START),
                last.to_string(),
            ],
        ),
        vec![None, None, Some((3, (streamed, after_delta)))],
    )
    .await;
    route_worker(&env, parent.base_url(), worker.base_url());
    let scope = if format == "json" {
        "--title=Worker test"
    } else {
        "--ephemeral"
    };
    let mut child = temporary_command(
        &env,
        &[
            "run",
            "--yes",
            scope,
            "--wait-for-jobs=30",
            "--max-steps",
            "3",
            "--format",
            format,
            "-o",
            "answer.txt",
            "Coordinate the scan.",
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let text = format == "text";
    let mut prefix = if text {
        through_wait(child.stderr.as_mut().unwrap(), true).await
    } else {
        through_wait(child.stdout.as_mut().unwrap(), false).await
    };
    pending.await.unwrap();
    assert_eq!(worker.request_count(), 1);
    assert_eq!(worker.recorded_requests()[0].json()["model"], CHEAP_MODEL);
    assert_eq!(parent.request_count(), 2);
    assert!(child.try_wait().unwrap().is_none());
    assert!(!env.workspace.join("answer.txt").exists());
    release.send(()).unwrap();
    delta.await.unwrap();
    let answer = through_continuation(&mut child, format, &mut prefix).await;
    assert!(child.try_wait().unwrap().is_none());
    assert!(!env.workspace.join("answer.txt").exists());
    finish.send(()).unwrap();
    let mut out = child.wait_with_output().await.unwrap();
    if text {
        out.stderr.splice(..0, prefix);
        out.stdout.splice(..0, answer);
    } else {
        out.stdout.splice(..0, prefix);
    }
    assert_exit(&out, i32::from(fails), format);
    assert_eq!(worker.request_count(), 1);
    assert_eq!(parent.request_count(), 3);
    let requests = parent.recorded_requests();
    assert!(!requests[1].body.contains(REPORT));
    let messages = requests[2].json()["messages"].to_string();
    assert_eq!(messages.matches(START).count(), 1);
    assert_eq!(messages.matches(REPORT).count(), 1);
    assert_eq!(messages.matches("Coordinate the scan.").count(), 1);
    worker.shutdown().await;
    parent.shutdown().await;
    let stdout = stdout_of(&out);
    let stderr = stderr_of(&out);
    assert!(!stderr.contains(REPORT));
    assert!(!stderr.contains(TEST_API_KEY) && !stdout.contains(TEST_API_KEY));
    assert_eq!(stderr.contains(ERROR), fails, "{stderr}");
    if format != "json" {
        assert!(!stdout.contains(REPORT));
    }
    match format {
        "json" => check_native(&env, &stdout, fails),
        "opencode" => check_opencode(&stdout, fails),
        _ => {
            assert_eq!(stdout, format!("{START}\n{FOLLOWUP}\n"));
            assert_eq!(stderr.matches("waiting for 1 background job").count(), 1);
            assert_eq!(stderr.contains("| completed | 3 steps |"), !fails);
            assert_eq!(stderr.contains("tokens and cost include workers"), !fails);
        }
    }
    if fails {
        assert!(!env.workspace.join("answer.txt").exists());
    } else {
        assert_eq!(env.read_workspace_file("answer.txt"), FOLLOWUP);
    }
    if format != "json" {
        assert!(!env.db_path().exists());
        no_run_scratch(&env);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_report_streams_the_resumed_parent_before_a_fatal_provider_error() {
    for format in ["json", "opencode", "text"] {
        tokio::time::timeout(Duration::from_secs(30), run(format, true))
            .await
            .expect("failed continuation should terminate");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_report_publishes_only_the_completed_parent_followup() {
    for format in ["json", "opencode", "text"] {
        tokio::time::timeout(Duration::from_secs(30), run(format, false))
            .await
            .expect("successful continuation should terminate");
    }
}
