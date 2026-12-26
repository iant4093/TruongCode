use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_arrow_review_can_back_out_of_always_and_read_exactly_once() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("permission_choices.jsonl");
        fs::write(
            &cassette,
            approval_cassette("read", serde_json::json!({"path":"greeting.txt"})),
        )
        .unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let cmd = Pty::fixture_command(
            root.path(),
            server.base_url(),
            &[mode],
            None,
            None,
            None,
            None,
        );
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"Read one file\r");
        screen.wait(
            &mut term,
            &[
                "permission required",
                "allow once",
                "R Deny with note",
                "Select",
            ],
        );
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["> a  allow always", "Enter Choose"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &[
                "Always allow this target here?",
                "S Save and run",
                "greeting.txt",
            ],
            &["allow once"],
        );
        assert_eq!(server.request_count(), 1);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["> a  allow always", "Enter Choose"],
            &["S Save and run"],
        );
        term.send(b"\x1b[D");
        screen.wait(&mut term, &["> y  allow once", "Enter Choose"]);
        assert_eq!(server.request_count(), 1);
        term.send(b"\r");
        screen.check(&mut term, &["All done", "ready"], &["permission required"]);
        term.send(b"\x03\x03");
        wait_for_export_exit(&mut term, 0);
        let calls = server.recorded_requests();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].body.matches("private tool payload").count(), 1);
        let public = Pty::primary(&term.bytes);
        for private in ["greeting.txt", "private tool payload", "S Save and run"] {
            assert!(!public.contains(private));
        }
        server.shutdown().await;
    }
}
