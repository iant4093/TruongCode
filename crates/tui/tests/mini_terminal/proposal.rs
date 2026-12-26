use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edit_approval_preserves_relative_positions_across_resizes_until_explicit_denial() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("proposal.jsonl");
        fs::write(
            &cassette,
            approval_cassette(
                "edit",
                serde_json::json!({
                    "path":"greeting.txt",
                    "old_string":"const a = 1\nconst b = 2\n",
                    "new_string":"const a = 3\n"
                }),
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
        term.send(b"Review the proposal\r");
        for (rows, cols) in [(30, 120), (36, 36), (24, 80)] {
            if cols != 120 {
                screen = WorkbenchScreen {
                    parser: vt100::Parser::new(
                        rows.try_into().unwrap(),
                        cols.try_into().unwrap(),
                        0,
                    ),
                    parsed: term.bytes.len(),
                };
                term.resize(rows, cols);
            }
            let mut expected = vec!["permission required", "target", "allow once", "deny"];
            let mut absent = vec!["private tool payload"];
            if cols == 36 {
                expected.extend(["- const a = 1", "- const b = 2", "+ const a = 3"]);
                absent.extend(["Relative lines", "1 - const a = 1", "1 + const a = 3"]);
            } else {
                expected.extend([
                    "Relative lines",
                    "1 - const a = 1",
                    "2 - const b = 2",
                    "1 + const a = 3",
                ]);
            }
            screen.check(&mut term, &expected, &absent);
            // The exact target may wrap inside the last component. Join
            // only the cells within the painted approval, excluding its border.
            let width = cols.saturating_sub(6).clamp(40, 82).min(cols);
            let painted: String = screen
                .parser
                .screen()
                .rows((cols - width) / 2 + 1, width - 2)
                .map(|row| row.trim().to_owned())
                .collect();
            assert!(painted.contains("/project/greeting.txt"), "{painted}");
            assert_eq!(server.request_count(), 1);
        }
        term.send(b"n");
        screen.check(
            &mut term,
            &["All done", "ready"],
            &["permission required", "Relative lines"],
        );
        // A recovered assistant reply still reports the denied edit at exit.
        term.send(b"\x03\x03");
        wait_for_export_exit(&mut term, 2);
        let output = String::from_utf8_lossy(&term.bytes);
        assert!(!output.contains("\x1b[6n") && !output.contains(KEY));
        assert_eq!(server.request_count(), 2);
        let calls = server.recorded_requests();
        assert!(calls[1].body.contains("permission denied"));
        assert!(calls
            .iter()
            .all(|call| !call.body.contains("private tool payload")));
        assert_eq!(
            fs::read_to_string(root.path().join("project/greeting.txt")).unwrap(),
            "private tool payload"
        );
        let public = Pty::primary(&term.bytes);
        for private in [
            "Relative lines",
            "const a =",
            "const b =",
            "greeting.txt",
            "private tool payload",
        ] {
            assert!(!public.contains(private), "{mode} leaked {private}");
        }
        server.shutdown().await;
    }
}
