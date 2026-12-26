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
    for (mode, failed) in [("tui", false), ("mini", true)] {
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
            r#"{"terminal_status":"results"}"#,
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
