use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn denied_tool_receives_only_the_reviewed_note_in_both_private_terminal_layouts() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("feedback.jsonl");
        fs::write(
            &cassette,
            approval_cassette(
                "write",
                serde_json::json!({"path":"greeting.txt","content":"must never write this"}),
            ),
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
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        fs::write(
            &paths.project_config,
            "default_model='fixture'\n[permissions]\nedit='ask'\n",
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"Review changes\r");
        screen.wait(
            &mut term,
            &["permission required", "allow once", "R Deny with note"],
        );
        term.send(b"r");
        screen.check(
            &mut term,
            &["Deny with note", "Saved in chat", "Esc Back"],
            &["allow once"],
        );
        term.send(b"DISCARDED_NOTE");
        screen.wait(&mut term, &["DISCARDED_NOTE", "Enter Deny and send"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["permission required", "allow once", "R Deny with note"],
            &["DISCARDED_NOTE"],
        );
        term.send(b"r");
        screen.check(
            &mut term,
            &["Deny with note", "Saved in chat", "Esc Back"],
            &["allow once"],
        );
        term.send(b"\x1b[200~NO_PASTE\ny\r\x1b[201~");
        screen.check(
            &mut term,
            &["Use one line", "Ctrl+U"],
            &["NO_PASTE", "Enter Deny and send"],
        );
        term.send(b"\x15yanr NOTE_PRIVATE");
        screen.wait(&mut term, &["yanr NOTE_PRIVATE", "Enter Deny and send"]);
        assert_eq!(server.request_count(), 1);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["All done", "ready"],
            &["permission required", "Deny with note"],
        );
        term.send(b"\x03\x03");
        wait_for_export_exit(&mut term, 2);
        assert_eq!(server.request_count(), 2);
        let calls = server.recorded_requests();
        assert_eq!(calls[1].body.matches("yanr NOTE_PRIVATE").count(), 1);
        assert!(calls[1].body.contains("permission denied"));
        assert_eq!(
            fs::read_to_string(root.path().join("project/greeting.txt")).unwrap(),
            "private tool payload"
        );
        let public = Pty::primary(&term.bytes);
        for private in ["DISCARDED_NOTE", "NO_PASTE", "private tool payload"] {
            assert!(calls.iter().all(|c| !c.body.contains(private)));
            assert!(!public.contains(private));
        }
        for private in ["NOTE_PRIVATE", "greeting.txt", "Deny with note"] {
            assert!(!public.contains(private), "{mode} leaked {private}");
        }
        server.shutdown().await;
    }
}
