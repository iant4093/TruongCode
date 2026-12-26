use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failure_is_visible_on_the_private_screen_with_terminal_alerts_disabled() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("terminal.jsonl");
        fs::write(
            &cassette,
            serde_json::json!({"status":400,"sse_frames":["The provider returned an error."]})
                .to_string(),
        )
        .unwrap();
        let server = MockCassetteServer::start(&cassette).await;
        let cmd = Pty::fixture_command(
            root.path(),
            server.base_url(),
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let mut term = Pty::attach(cmd, false);
        term.wait("\x1b[?1049h");
        term.wait("\x1b[?25h");
        term.send(b"fail this turn\r");
        term.wait("Session failed");
        term.send(b"\x03\x03");
        wait_for_export_exit(&mut term, 1);
        assert_eq!(server.request_count(), 1);
        let bytes = String::from_utf8_lossy(&term.bytes);
        assert!(bytes.rfind("Session failed").unwrap() < bytes.rfind("\x1b[?1049l").unwrap());
        assert!(
            !bytes.contains("\x1b]9;") && !bytes.contains("\x1b]7501;") && !bytes.contains(KEY)
        );
        server.shutdown().await;
    }
}
