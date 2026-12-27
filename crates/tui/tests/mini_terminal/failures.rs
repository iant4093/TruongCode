use super::*;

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
