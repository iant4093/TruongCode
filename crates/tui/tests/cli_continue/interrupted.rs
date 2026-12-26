//! A provider EOF after a real delta must not look like a finished answer.
use super::*;

const PARTIAL: &str = "First piece 🧭";
const ANSWER: &str = "Recovery succeeded";
const PROMPT: &str = "PRIVATE_START_PROMPT";
const CUTOFF: &str = "stream ended before message_stop";

/// Send ordinary SSE headers and data through the actual provider, then end
/// the HTTP body before content_block_stop, message_delta and message_stop.
fn cut_off(text: &str) -> String {
    let mut turn: Value = serde_json::from_str(&text_turn(text)).unwrap();
    let frames = turn["sse_frames"].as_array_mut().unwrap();
    assert!(frames[2].as_str().unwrap().contains("content_block_delta"));
    frames.truncate(3);
    turn.to_string()
}

fn check_native(events: &[AgentEvent], id: Uuid, answer: &str, failed: bool) {
    assert_eq!(first_session_id(events), id);
    assert!(events.iter().filter_map(event_session_id).all(|s| s == id));
    let deltas: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, [answer]);
    let errors: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Error {
                session_id,
                message,
                fatal,
            } => Some((session_id, message, fatal)),
            _ => None,
        })
        .collect();
    assert_eq!(errors.len(), usize::from(failed));
    if failed {
        assert_eq!(errors[0].0, &Some(id));
        assert!(errors[0].1.contains(CUTOFF) && *errors[0].2);
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::StepFinished { .. }))
            .count(),
        usize::from(!failed)
    );
    let expected = if failed {
        TurnStopReason::Error
    } else {
        TurnStopReason::Completed
    };
    assert!(
        matches!(events.last(), Some(AgentEvent::TurnFinished{reason,..}) if *reason == expected)
    );
}

fn check_opencode(stdout: &str, id: Uuid, answer: &str, failed: bool) {
    let rows: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(rows.iter().all(|row| row["sessionID"] == json!(id)));
    let kinds: Vec<_> = rows
        .iter()
        .map(|row| row["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "step_start",
            "text",
            if failed { "error" } else { "step_finish" }
        ]
    );
    assert_eq!(rows[1]["part"]["text"], answer);
    assert_eq!(rows[1]["part"]["messageID"], rows[0]["part"]["messageID"]);
    if failed {
        assert_eq!(rows[2]["error"]["type"], "provider");
        assert!(rows[2]["error"]["message"]
            .as_str()
            .unwrap()
            .contains(CUTOFF));
    } else {
        assert_eq!(rows[2]["part"]["reason"], "stop");
        assert_eq!(rows[2]["part"]["tokens"]["output"], 7);
    }
}

async fn cutoff_and_recovery(format: Option<&str>, partial: &str) {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(write_cassette(
        &env,
        "cutoff",
        &[cut_off(partial), text_turn(ANSWER)],
    ))
    .await;
    env.write_models(server.base_url());
    let mut args = vec!["run", "-o", "answer.txt"];
    args.extend(format);
    let mut first = args.clone();
    first.extend(["--title", "Interrupted run", PROMPT]);
    let out = env.run_cli(&first, Some(TEST_API_KEY), None).await;
    assert_exit(&out, 1, "unexpected provider EOF");
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("error:") && stderr.contains(CUTOFF),
        "{stderr}"
    );
    assert!(!stderr.contains("completed") && !stderr.contains(PARTIAL));
    assert!(!env.workspace.join("answer.txt").exists());
    assert_eq!(server.request_count(), 1, "no retry after a delta");
    let sessions = env.repository().list_sessions().unwrap();
    assert_eq!(sessions.len(), 1);
    let id = sessions[0].id;
    let messages = env.repository().load_messages(id).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].role, Role::Assistant);
    assert_eq!(message_text(&messages[1]), partial);

    args.extend(["--continue", "Try again"]);
    let ok = env.run_cli(&args, Some(TEST_API_KEY), None).await;
    assert_exit(&ok, 0, "continuation after provider EOF");
    assert_eq!(env.read_workspace_file("answer.txt"), ANSWER);
    assert_eq!(server.request_count(), 2);
    let requests = server.recorded_requests();
    let history = requests[1].json()["messages"].to_string();
    assert!(history.contains(PROMPT) && history.contains(PARTIAL) && history.contains("Try again"));
    server.shutdown().await;
    assert_eq!(env.repository().list_sessions().unwrap().len(), 1);
    let messages = env.repository().load_messages(id).unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(message_text(&messages[3]), ANSWER);
    for (output, answer, failed) in [(&out, partial, true), (&ok, ANSWER, false)] {
        let stdout = stdout_of(output);
        let stderr = stderr_of(output);
        for line in [&stdout, &stderr] {
            assert!(!line.contains(TEST_API_KEY) && !line.contains(PROMPT));
        }
        match format {
            Some("--json") => check_native(&parse_events(&stdout), id, answer, failed),
            Some("--format=opencode") => check_opencode(&stdout, id, answer, failed),
            None if !failed => {
                assert!(stdout.starts_with(&format!("{answer}\n\nsession {id} | completed |")));
            }
            _ => {
                assert_eq!(stdout, format!("{}\n", answer.trim_end_matches('\n')));
                assert_eq!(stderr.contains("| completed |"), !failed);
            }
        }
        assert!(stdout.ends_with('\n'));
    }
}

#[tokio::test]
async fn human_provider_eof_keeps_partial_line_separate_and_allows_continuation() {
    cutoff_and_recovery(None, PARTIAL).await;
}

#[tokio::test]
async fn text_provider_eof_ends_the_partial_line_once_and_allows_continuation() {
    cutoff_and_recovery(Some("--format=text"), PARTIAL).await;
    cutoff_and_recovery(Some("--format=text"), &format!("{PARTIAL}\n")).await;
}

#[tokio::test]
async fn json_provider_eof_preserves_fatal_turn_boundary_and_allows_continuation() {
    cutoff_and_recovery(Some("--json"), PARTIAL).await;
}

#[tokio::test]
async fn opencode_provider_eof_preserves_partial_text_before_error_and_allows_continuation() {
    cutoff_and_recovery(Some("--format=opencode"), PARTIAL).await;
}

#[tokio::test]
async fn provider_eof_with_a_well_formed_schema_fragment_does_not_publish_an_answer() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let schema = json!({"type":"object","properties":{"n":{"type":"string"}},
                        "required":["n"],"additionalProperties":false});
    env.write_workspace_file("shape.json", &schema.to_string());
    let fragment = cut_off(r#"{"n":"PRIVATE_FRAGMENT"}"#);
    let server = MockCassetteServer::start(write_cassette(&env, "shape", &vec![fragment; 3])).await;
    env.write_models(server.base_url());
    for format in [None, Some("--format=text"), Some("--format=opencode")] {
        let mut args = vec![
            "run",
            "--ephemeral",
            "--output-schema",
            "shape.json",
            "-o",
            "unused.json",
            "Return JSON",
        ];
        args.extend(format);
        let out = run_child(temporary_command(&env, &args), "cut off JSON", None).await;
        assert_exit(&out, 1, "valid fragment without a message_stop");
        assert!(!env.workspace.join("unused.json").exists());
        assert!(!stderr_of(&out).contains("PRIVATE_FRAGMENT"));
        if format == Some("--format=opencode") {
            let stdout = stdout_of(&out);
            assert!(!stdout.contains("PRIVATE_FRAGMENT"));
            let rows: Vec<Value> = stdout
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["type"], "step_start");
            assert_eq!(rows[1]["type"], "error");
            assert_eq!(rows[1]["error"]["type"], "provider");
        } else {
            assert!(out.stdout.is_empty());
        }
        no_run_scratch(&env);
    }
    assert_eq!(server.request_count(), 3);
    assert!(!env.db_path().exists());
    server.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_cancel_on_a_held_stream_is_an_interrupt_instead_of_provider_eof() {
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::sync::oneshot;

    let env = TestEnv::new();
    env.write_project_config("allow");
    let (sent, arrived) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    let server = MockCassetteServer::start_with_frame_gates(
        one_text_cassette(&env, "held", PARTIAL),
        vec![Some((3, (sent, hold)))],
    )
    .await;
    env.write_models(server.base_url());
    let mut child = temporary_command(
        &env,
        &[
            "run",
            "--ephemeral",
            "--format=opencode",
            "-o",
            "unused.txt",
            PROMPT,
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    // Wait for the parent renderer to see the delta. The provider cannot end
    // the stream or publish the finish frames before this child has exited.
    let (out, start, last) = tokio::time::timeout(Duration::from_secs(20), async {
        arrived.await.unwrap();
        let start: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(start["type"], "step_start");
        let pid = child.id().unwrap();
        assert!(std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .unwrap()
            .success());
        let out = child.wait_with_output().await.unwrap();
        let last: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert!(lines.next_line().await.unwrap().is_none());
        (out, start, last)
    })
    .await
    .expect("cancellation drains the held turn");
    let _ = release.send(());
    assert_exit(&out, 143, "SIGTERM during provider stream");
    assert_eq!(last["sessionID"], start["sessionID"]);
    assert_eq!(last["type"], "error");
    assert_eq!(last["error"]["type"], "interrupted");
    assert!(!stderr_of(&out).contains(CUTOFF));
    assert!(!env.workspace.join("unused.txt").exists());
    assert_eq!(server.request_count(), 1);
    no_run_scratch(&env);
    server.shutdown().await;
}
