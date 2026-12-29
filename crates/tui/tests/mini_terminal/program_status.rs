use super::*;

const START: &str = "\x1b]7501;";
const IDLE: &str = "\x1b]7501;state=idle:app=truongcode\x1b\\";
const CLEAR: &str = "\x1b]7501;state=clear\x1b\\";

fn fixture(root: &Path, url: &str, args: &[&str], enabled: bool) -> Pty {
    let cmd = Pty::fixture_command(root, url, args, Some("1"), None, None, None);
    if enabled {
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"terminal_status":true}"#,
        )
        .unwrap();
    }
    Pty::attach(cmd, false)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn program_status_tracks_a_real_turn_and_erases_records_on_both_private_screens() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("read.jsonl");
        fs::write(
            &cassette,
            approval_cassette("read", serde_json::json!({"path":"greeting.txt"})),
        )
        .unwrap();
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let server = MockCassetteServer::start_with_gate(cassette, Some((arrived, held))).await;
        let mut term = fixture(root.path(), server.base_url(), &[mode], true);
        term.wait(IDLE);
        term.send(b"check private path\r");
        term.wait("\x1b]7501;state=working:app=truongcode\x1b\\");
        term.wait("\x1b]7501;state=working:app=truongcode:id=t1\x1b\\");
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        release.send(()).unwrap();
        term.wait("permission required");
        term.wait("\x1b]7501;state=blocked:kind=permission:app=truongcode\x1b\\");
        term.wait("\x1b]7501;state=blocked:kind=permission:app=truongcode:id=t1\x1b\\");
        term.send(b"y");
        term.wait("\x1b]7501;state=clear:id=t1\x1b\\");
        term.wait(IDLE);
        term.shutdown();
        let bytes = String::from_utf8_lossy(&term.bytes);
        assert_eq!(bytes.matches(CLEAR).count(), 1);
        assert_eq!(bytes.matches(IDLE).count(), 2);
        assert!(bytes.find(CLEAR).unwrap() < bytes.rfind(LEAVE).unwrap());
        for report in bytes.split(START).skip(1) {
            let status = report.split_once("\x1b\\").unwrap().0;
            for pair in status.split(':') {
                assert!(
                    matches!(
                        pair,
                        "state=idle"
                            | "state=working"
                            | "state=blocked"
                            | "state=clear"
                            | "kind=permission"
                            | "app=truongcode"
                            | "id=t1"
                    ),
                    "{status:?}"
                );
            }
        }
        assert_eq!(server.request_count(), 2);
        server.shutdown().await;
    }
}

#[test]
fn program_status_never_appears_without_opt_in_or_in_scrollback() {
    for (args, enabled) in [
        (&["tui"][..], false),
        (&["mini"], false),
        (&["mini", "--scrollback"], true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut term = fixture(root.path(), "http://127.0.0.1:1", args, enabled);
        term.wait("RECENT_REPLY");
        term.shutdown();
        assert!(!String::from_utf8_lossy(&term.bytes).contains(START));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn program_results_focus_tracks_both_screens_without_ringing_or_sending_text() {
    for (mode, failed, alerts) in [
        ("tui", false, false),
        ("mini", true, false),
        ("tui", true, true),
        ("mini", false, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let cassette = root.path().join("held.jsonl");
        let turn = if failed {
            serde_json::json!({"status":400,"sse_frames":["PRIVATE_RESULT"]}).to_string()
        } else {
            include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
                .lines()
                .nth(3)
                .unwrap()
                .to_owned()
        };
        fs::write(&cassette, turn).unwrap();
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let server = MockCassetteServer::start_with_gate(cassette, Some((arrived, held))).await;
        let dir = root.path();
        let cmd =
            Pty::fixture_command(dir, server.base_url(), &[mode], Some("1"), None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        fs::write(
            paths.data_dir.join("tui-view.json"),
            if alerts {
                r#"{"terminal_status":"results","desktop_alerts":true}"#
            } else {
                r#"{"terminal_status":"results"}"#
            },
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait("\x1b[?1004h");
        term.wait(IDLE);
        term.send(b"PRIVATE_QUESTION\r");
        term.wait("\x1b]7501;state=working:app=truongcode:id=t1\x1b\\");
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        term.send(b"\x1b[O");
        // Wait for a fresh resize paint after delivering FocusLost. Busy
        // turns do not necessarily draw an insertion cursor.
        term.resize(29, 118);
        term.wait("\x1b[2J");
        release.send(()).unwrap();
        let state = if failed { "error" } else { "done" };
        term.wait(&format!("\x1b]7501;state={state}:app=truongcode\x1b\\"));
        term.wait(&format!(
            "\x1b]7501;state={state}:app=truongcode:id=t1\x1b\\"
        ));
        term.send(b"\x1b[I");
        term.wait("\x1b]7501;state=clear:id=t1\x1b\\");
        term.wait(IDLE);
        if failed {
            // Mini propagates the last failed turn's exit code.
            term.send(b"\x03\x03");
            wait_for_export_exit(&mut term, 1);
        } else {
            term.shutdown();
        }
        let bytes = String::from_utf8_lossy(&term.bytes);
        assert!(!bytes.contains(KEY) && !bytes.contains("\x1b[6n"));
        assert_eq!(bytes.matches(CLEAR).count(), 1);
        assert_eq!(bytes.matches("\x1b[?1004l").count(), 1);
        assert_eq!(bytes.matches(&format!("7501;state={state}")).count(), 2);
        let message = if failed { "failed" } else { "finished" };
        let notification = format!("\x1b]9;TruongCode session {message}\x1b\\");
        assert_eq!(bytes.matches("\x1b]9;").count(), usize::from(alerts));
        assert_eq!(bytes.matches(&notification).count(), usize::from(alerts));
        assert!(!Pty::primary(&term.bytes).contains("\x1b]9;"));
        for report in bytes.split(START).skip(1) {
            let report = report.split_once("\x1b\\").unwrap().0;
            assert!(
                !report.contains("PRIVATE")
                    && !report.contains("msg=")
                    && !report.contains("title=")
            );
        }
        assert_eq!(server.request_count(), 1);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_fullscreen_profile_does_not_answer_a_note_or_a_confirmation() {
    for mode in ["mini", "tui"] {
        for enabled in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let cassette = dir.join("request.jsonl");
            fs::write(
                &cassette,
                approval_cassette("read", serde_json::json!({"path":"greeting.txt"})),
            )
            .unwrap();
            let server = MockCassetteServer::start(cassette).await;
            let cmd =
                Pty::fixture_command(dir, server.base_url(), &[mode], Some("1"), None, None, None);
            let paths =
                ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
            let profile = if enabled {
                r#"{"keybinds":{"permission.prompt.fullscreen":"f6","settings.open":"f6"}}"#
            } else {
                r#"{"keybinds":{"permission.prompt.fullscreen":false,"settings.open":"f6"}}"#
            };
            let keys = paths.data_dir.join("tui-keys.json");
            fs::write(&keys, profile).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            term.send(b"Review the file\r");
            let normal = if enabled {
                "F6 Full screen"
            } else {
                "Esc Deny"
            };
            let expected = [
                "permission required",
                "greeting.txt",
                "allow once",
                "R Deny with note",
                normal,
            ];
            let stale = [
                "Ctrl+F Full screen",
                "Ctrl+F Restore",
                "F6 Restore",
                "Transcript display",
            ];
            screen.check(&mut term, &expected, &stale);
            term.send(b"\x06\x1b[17~");
            if enabled {
                screen.check(
                    &mut term,
                    &[
                        "F6 Restore",
                        "permission required",
                        "allow once",
                        "greeting.txt",
                    ],
                    &["Ctrl+F", "Transcript display", normal],
                );
                term.send(b"\x1b[17~");
                screen.check(&mut term, &expected, &stale);
            }
            term.send(b"r");
            screen.wait(&mut term, &["Deny with note", "Saved in chat"]);
            term.send(b"\x1b[17~DISCARDED_NOTE");
            screen.check(
                &mut term,
                &["DISCARDED_NOTE", "Esc Back"],
                &["allow once", "Transcript display"],
            );
            term.send(b"\x1b");
            screen.check(&mut term, &expected, &stale);
            term.send(b"\x1b[C");
            screen.wait(&mut term, &["> a  allow always", "Enter Choose"]);
            term.send(b"\r");
            screen.check(
                &mut term,
                &["Always allow this target here?", "S Save and run"],
                &["allow once", "F6 Restore", "F6 Full screen"],
            );
            term.send(b"\x1b[17~\x1b");
            screen.check(
                &mut term,
                &["> a  allow always", "Enter Choose"],
                &["S Save and run", "Transcript display"],
            );
            term.send(b"\x1b[D");
            screen.wait(&mut term, &["> y  allow once", "Enter Choose"]);
            assert_eq!(server.request_count(), 1);
            term.send(b"\r");
            screen.check(&mut term, &["All done", "ready"], &["permission required"]);
            term.send(b"\x1b[17~");
            screen.wait(&mut term, &["Transcript display"]);
            term.send(b"\x1b");
            screen.check(&mut term, &["All done", "ready"], &["Transcript display"]);
            term.shutdown();
            let calls = server.recorded_requests();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[1].body.matches("private tool payload").count(), 1);
            assert!(!calls[1].body.contains("DISCARDED_NOTE"));
            assert_eq!(fs::read_to_string(&keys).unwrap(), profile);
            let primary = Pty::primary(&term.bytes);
            for private in [
                "greeting.txt",
                "private tool payload",
                "DISCARDED_NOTE",
                "S Save and run",
            ] {
                assert!(!primary.contains(private));
            }
            server.shutdown().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_desktop_alerts_only_emit_generic_input_once_and_never_replay_on_focus() {
    for (mode, blurred) in [("mini", true), ("tui", true), ("tui", false)] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let cassette = dir.join("read.jsonl");
        fs::write(
            &cassette,
            approval_cassette("read", serde_json::json!({"path":"greeting.txt"})),
        )
        .unwrap();
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let server = MockCassetteServer::start_with_gate(cassette, Some((arrived, held))).await;
        let cmd =
            Pty::fixture_command(dir, server.base_url(), &[mode], Some("1"), None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"desktop_alerts":true}"#,
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait("\x1b[?1004h");
        term.send(b"PRIVATE_INPUT\r");
        tokio::time::timeout(Duration::from_secs(10), ready)
            .await
            .unwrap()
            .unwrap();
        if blurred {
            term.send(b"\x1b[O");
            term.resize(29, 118);
            term.wait("\x1b[2J");
        }
        release.send(()).unwrap();
        term.wait("permission required");
        let notification = "\x1b]9;TruongCode needs input\x1b\\";
        if blurred {
            term.wait(notification);
        }
        for (rows, cols) in [(31, 116), (28, 117)] {
            term.send(b"\x1b[I\x1b[O");
            term.resize(rows, cols);
            term.wait("\x1b[2J");
            term.wait("permission required");
            term.wait("\x1b[?25l");
        }
        // Resize and focus events can arrive in either order. A pending
        // redraw can already contain the same permission title. Round-trip
        // the review controls before answering so both fresh layouts must
        // have been painted in response to input after the focus change.
        term.send(b"\x1b[I");
        term.resize(30, 120);
        term.wait("\x1b[2J");
        term.wait("permission required");
        term.wait("\x1b[?25l");
        let mut screen = WorkbenchScreen::new();
        for (layout, hidden) in [
            ("Ctrl+F Restore", "Ctrl+F Full screen"),
            ("Ctrl+F Full screen", "Ctrl+F Restore"),
        ] {
            term.send(b"\x06");
            screen.check(
                &mut term,
                &[
                    "permission required",
                    "allow once",
                    "allow always",
                    "deny",
                    layout,
                ],
                &[hidden],
            );
        }
        term.send(b"y");
        // A private Mini screen uses the workbench's lower-case status.
        // Ratatui can move across unchanged cells within any of these
        // labels. Require the entire reply, completion and idle composer
        // together on the painted screen, not isolated output fragments.
        let (completed, prompt) = if mode == "mini" {
            ("Done -", "Ask or type / for commands")
        } else {
            (
                "Turn complete · 2 steps",
                "Ask opencode-rs to build, explain or plan",
            )
        };
        screen.check(
            &mut term,
            &["All done", "● ready", completed, "2 steps", prompt],
            &[
                "permission required",
                "allow always",
                "Esc cancels the turn",
            ],
        );
        // A completed modal must relinquish keyboard input without
        // submitting another turn or replaying the alert.
        term.send(b"PRIVATE_NEXT_DRAFT");
        screen.check(
            &mut term,
            &["All done", "● ready", completed, "PRIVATE_NEXT_DRAFT"],
            &["permission required", prompt],
        );
        term.shutdown();
        let bytes = String::from_utf8_lossy(&term.bytes);
        assert!(!bytes.contains(START));
        assert_eq!(bytes.matches("\x1b]9;").count(), usize::from(blurred));
        assert_eq!(bytes.matches(notification).count(), usize::from(blurred));
        let public = Pty::primary(&term.bytes);
        for private in [
            "\x1b]9;",
            "PRIVATE_INPUT",
            "PRIVATE_NEXT_DRAFT",
            "greeting.txt",
            "private tool payload",
            "All done",
        ] {
            assert!(!public.contains(private), "released {private}");
        }
        assert_eq!(bytes.matches("\x1b[?1004l").count(), 1);
        assert_eq!(server.request_count(), 2);
        server.shutdown().await;
    }
}
