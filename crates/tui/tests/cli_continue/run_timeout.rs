//! Hold the provider or a real background process open until the CLI
//! exits. A network error or a fast final answer cannot satisfy the test.
use super::*;
use tokio::sync::oneshot;

const CUTOFF: &str = "Run timed out after 2s.";
const PARTIAL: &str = "partial sentence";

fn cancelled_once(events: &[AgentEvent]) {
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
            reason: TurnStopReason::Cancelled,
            ..
        })
    ));
    assert!(!events
        .iter()
        .any(|e| matches!(e, AgentEvent::Error { fatal: true, .. })));
}

#[tokio::test]
async fn run_timeout_cancels_one_stream_and_resumes_the_saved_chat_normally() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let (sent, mut arrived) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    let server = MockCassetteServer::start_with_frame_gates(
        write_cassette(
            &env,
            "timeout-then-resume",
            &[text_turn(PARTIAL), text_turn("All done.")],
        ),
        vec![Some((3, (sent, hold))), None],
    )
    .await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--json",
                "--title",
                "Example",
                "--max-steps=4",
                "--timeout=2",
                "first",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    arrived
        .try_recv()
        .expect("held frame reached before cancellation");
    let _ = release.send(());
    assert_exit(&out, 124, "stream cancelled by deadline");
    assert!(stderr_of(&out).contains(CUTOFF));
    let events = parse_events(&stdout_of(&out));
    let id = first_session_id(&events);
    cancelled_once(&events);
    assert!(events
        .iter()
        .any(|e| matches!(e,AgentEvent::TextDelta{delta,..} if delta==PARTIAL)));
    assert_eq!(server.request_count(), 1);
    let next = env
        .run_cli(
            &["run", "--session", &id.to_string(), "--json", "try again"],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&next, 0, "explicit continuation");
    let events = parse_events(&stdout_of(&next));
    assert_eq!(first_session_id(&events), id);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        })
    ));
    assert!(!stderr_of(&next).contains(CUTOFF));
    assert_eq!(server.request_count(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn run_timeout_reports_one_interruption_and_never_exports_partial_text() {
    for format in ["--format=opencode", "--format=final"] {
        let env = TestEnv::new();
        env.write_project_config("allow");
        let (sent, mut arrived) = oneshot::channel();
        let (release, hold) = oneshot::channel();
        let server = MockCassetteServer::start_with_frame_gates(
            one_text_cassette(&env, "timeout-output", PARTIAL),
            vec![Some((3, (sent, hold)))],
        )
        .await;
        env.write_models(server.base_url());
        let mut cmd = temporary_command(
            &env,
            &[
                "run",
                "--ephemeral",
                "--timeout",
                "2",
                format,
                "-o",
                "answer.txt",
                "prompt",
            ],
        );
        if format == "--format=final" {
            cmd.arg("--retry-interrupted");
        }
        let out = run_child(cmd, "held output", None).await;
        arrived
            .try_recv()
            .expect("held frame reached before cancellation");
        let _ = release.send(());
        assert_exit(&out, 124, "timed out during output");
        assert!(stderr_of(&out).contains(CUTOFF));
        assert!(!stderr_of(&out).contains(PARTIAL));
        assert!(!env.workspace.join("answer.txt").exists());
        if format == "--format=opencode" {
            let rows: Vec<Value> = stdout_of(&out)
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["type"], "step_start");
            assert_eq!(rows[1]["sessionID"], rows[0]["sessionID"]);
            assert_eq!(rows[1]["type"], "error");
            assert_eq!(rows[1]["error"]["type"], "interrupted");
            assert_eq!(rows[1]["error"]["message"], CUTOFF);
        } else {
            assert!(out.stdout.is_empty());
        }
        no_run_scratch(&env);
        assert_eq!(server.request_count(), 1);
        server.shutdown().await;
    }
}

#[tokio::test]
async fn run_timeout_keeps_a_completed_answer_and_its_requested_file() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let server = MockCassetteServer::start(one_text_cassette(&env, "timely", "Ready.")).await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--format=final",
                "--timeout=60",
                "--max-steps=1",
                "--title",
                "Example",
                "-o",
                "answer.txt",
                "hello",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    assert_exit(&out, 0, "reply before deadline");
    assert_eq!(stdout_of(&out), "Ready.\n");
    assert_eq!(env.read_workspace_file("answer.txt"), "Ready.");
    assert!(!stderr_of(&out).contains("timed out"));
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn run_timeout_during_an_optional_title_preserves_the_completed_reply() {
    let env = TestEnv::new();
    env.write_project_config("allow");
    let config = std::fs::read_to_string(&env.config_path).unwrap();
    std::fs::write(
        &env.config_path,
        format!("title_model = \"{CHEAP_MODEL}\"\n{config}"),
    )
    .unwrap();
    let (sent, mut arrived) = oneshot::channel();
    let (release, hold) = oneshot::channel();
    let server = MockCassetteServer::start_with_frame_gates(
        write_cassette(
            &env,
            "timeout-title",
            &[text_turn("Complete."), text_turn("Unfinished title")],
        ),
        vec![None, Some((3, (sent, hold)))],
    )
    .await;
    env.write_models(server.base_url());
    let out = env
        .run_cli(
            &[
                "run",
                "--format=final",
                "--timeout=2",
                "-o",
                "answer.txt",
                "hello",
            ],
            Some(TEST_API_KEY),
            None,
        )
        .await;
    let _ = release.send(());
    assert_exit(&out, 0, "deadline only affected the auxiliary request");
    assert_eq!(server.request_count(), 2);
    arrived.try_recv().expect("title request had started");
    assert_eq!(stdout_of(&out), "Complete.\n");
    assert_eq!(env.read_workspace_file("answer.txt"), "Complete.");
    assert!(!stderr_of(&out).contains(CUTOFF));
    server.shutdown().await;
}
