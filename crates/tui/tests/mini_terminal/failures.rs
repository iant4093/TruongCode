use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_receipt_is_private_until_the_stream_recovers_once_with_the_next_draft_intact() {
    use opencode_core::MessagePart;
    for (args, reason) in [
        (&["tui"][..], "· HTTP 429"),
        (&["mini"], "· HTTP 429"),
        (&["mini", "--mono"], "| HTTP 429"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let server = MockCassetteServer::start_with_gates(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/cassettes/anthropic/retry_429_then_ok.jsonl"),
            vec![None, Some((arrived, held))],
        )
        .await;
        let (mut cmd, session) =
            Pty::session_fixture(root, server.base_url(), args, Some("1"), None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(session).unwrap();
        cmd.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"RETRY_ONLY_ONCE\r");
        screen.check(
            &mut term,
            &["Retry 1 after ", reason],
            &["slow down", "recovered"],
        );
        tokio::time::timeout(Duration::from_secs(12), ready)
            .await
            .unwrap()
            .unwrap();
        term.send(b"UNSENT_RETRY_DRAFT");
        screen.check(
            &mut term,
            &["Retry 1 after ", reason, "UNSENT_RETRY_DRAFT"],
            &["slow down", "recovered"],
        );
        release.send(()).unwrap();
        screen.check(
            &mut term,
            &["ready", "recovered", "UNSENT_RETRY_DRAFT"],
            &["Retry 1", "HTTP 429", "slow down"],
        );
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 2);
        for request in requests {
            assert!(request.body.contains("RETRY_ONLY_ONCE"));
            assert!(
                !request.body.contains("UNSENT_RETRY_DRAFT") && !request.body.contains("slow down")
            );
        }
        let after = db.load_messages(session).unwrap();
        assert_eq!(&after[..before.len()], before);
        assert_eq!(after.len(), before.len() + 2);
        let tail = &after[before.len()..];
        assert_eq!(tail[0].role, Role::User);
        assert_eq!(tail[1].role, Role::Assistant);
        assert_eq!(
            tail[1]
                .parts
                .iter()
                .filter(|p| matches!(
                    p,
                    MessagePart::StepMeta {
                        input_tokens: 14,
                        output_tokens: 2,
                        ..
                    }
                ))
                .count(),
            1
        );
        let durable = serde_json::to_string(&tail).unwrap();
        let primary = Pty::primary(&term.bytes);
        for private in ["Retry 1", "HTTP 429", "slow down", "UNSENT_RETRY_DRAFT"] {
            assert!(!primary.contains(private) && !durable.contains(private));
        }
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mini_pre_step_failure_is_readable_once_in_private_review_and_does_not_replay_in_a_retry() {
    let root = tempfile::tempdir().unwrap();
    let cassette = root.path().join("failed.jsonl");
    let answer = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
        .lines()
        .nth(3)
        .unwrap();
    let failed = serde_json::json!({"status":401,"sse_frames":[r#"{"type":"error","error":{"type":"authentication_error","message":"PRIVATE_AUTH_NOTICE"}}"#]});
    fs::write(&cassette, format!("{failed}\n{answer}\n")).unwrap();
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, gate) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gate(cassette, Some((arrived, gate))).await;
    let mut term = Pty::launch(root.path(), server.base_url(), &["--replay-limit", "1"]);
    term.wait("RECENT_REPLY");
    term.wait("Scrollback on");
    term.send(b"try now\r");
    let until = Instant::now() + Duration::from_secs(12);
    while server.request_count() == 0 {
        assert!(term.child.try_wait().unwrap().is_none() && Instant::now() < until);
        term.pump();
    }
    tokio::time::timeout(Duration::from_secs(3), ready)
        .await
        .unwrap()
        .unwrap();
    release.send(()).unwrap();
    term.wait("Notice available");
    term.send(F12);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["PRIVATE_AUTH_NOTICE", "HTTP 401", "Error"]);
    let shown = screen.parser.screen().contents();
    assert_eq!(shown.matches("PRIVATE_AUTH_NOTICE").count(), 1, "{shown}");
    assert!(!shown.contains("Turn ended with an error"));
    assert_eq!(server.request_count(), 1);
    term.send(F12);
    term.wait("Notice available");
    term.send(b"try once more\r");
    term.wait("All done");
    term.wait("1 step");
    term.shutdown();
    let sent = server.recorded_requests();
    assert_eq!(sent.len(), 2);
    assert!(!sent[1].body.contains("PRIVATE_AUTH_NOTICE"));
    assert!(sent[1].body.contains("try once more"));
    let public = Pty::primary(&term.bytes);
    for line in [
        "PRIVATE_AUTH_NOTICE",
        "HTTP 401",
        "provider authentication failed",
    ] {
        assert!(!public.contains(line), "{line}");
    }
    server.shutdown().await;
}
