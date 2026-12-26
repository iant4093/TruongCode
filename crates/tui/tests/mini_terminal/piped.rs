use super::*;

fn piped(root: &Path, url: &str, args: &[&str], payload: &[u8]) -> Pty {
    let cmd = Pty::fixture_command(root, url, args, None, None, None, None);
    let mut term = Pty::attach_input(cmd, false, geometry(30, 120), true);
    term.child.stdin.take().unwrap().write_all(payload).unwrap();
    term
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mini_receives_the_pipe_first_then_the_flag_and_reads_more_keys_from_the_terminal() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let cassette = path.join("piped.jsonl");
    let answer = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
        .lines()
        .nth(3)
        .unwrap();
    fs::write(
        &cassette,
        format!(
            "{answer}\n{}\n",
            answer.replace("All done", "SECOND_ANSWER")
        ),
    )
    .unwrap();
    let server = MockCassetteServer::start(cassette).await;
    let mut term = piped(
        path,
        server.base_url(),
        &["mini", "--prompt", "from flag"],
        "  piped 文\r\nsecond line  ".as_bytes(),
    );
    term.wait(ENTER);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["All done", "Done ·", "● ready"]);
    assert_eq!(server.request_count(), 1);
    let first = server.recorded_requests()[0].json();
    assert_eq!(
        first["messages"].as_array().unwrap().last().unwrap()["content"][0]["text"],
        "  piped 文\nsecond line  \nfrom flag"
    );
    term.send(b"accepted_keyboard");
    screen.wait(&mut term, &["accepted_keyboard"]);
    term.send(b"\r");
    screen.wait(&mut term, &["SECOND_ANSWER", "Done ·", "● ready"]);
    term.shutdown();
    let body = server.recorded_requests();
    assert_eq!(body.len(), 2);
    assert_eq!(body[1].body.matches("second line").count(), 1);
    assert_eq!(body[1].body.matches("accepted_keyboard").count(), 1);
    let public = Pty::primary(&term.bytes);
    for private in ["from flag", "piped", "accepted_keyboard", "SECOND_ANSWER"] {
        assert!(!public.contains(private), "{public:?}");
    }
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redirected_shell_text_is_data_and_never_runs_in_the_local_terminal() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let cassette = path.join("piped-literal.jsonl");
    let answer = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
        .lines()
        .nth(3)
        .unwrap();
    fs::write(&cassette, format!("{answer}\n")).unwrap();
    let server = MockCassetteServer::start(cassette).await;
    let raw = "! echo should_never_run > marker";
    let mut term = piped(path, server.base_url(), &["mini"], raw.as_bytes());
    term.wait(ENTER);
    WorkbenchScreen::new().wait(&mut term, &["All done", "Done ·", "● ready"]);
    term.shutdown();
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.recorded_requests()[0].body.matches(raw).count(), 1);
    assert!(!path.join("project/marker").exists());
    server.shutdown().await;
}

#[test]
fn malformed_mini_pipe_does_not_submit_the_flag_or_enter_raw_mode() {
    for input in [b"PRIVATE\xff".as_slice(), b"PRIVATE\0", b"PRIVATE\x1b[3m"] {
        let root = tempfile::tempdir().unwrap();
        let mut term = piped(
            root.path(),
            "http://127.0.0.1:1",
            &["mini", "--prompt", "FLAG_DATA"],
            input,
        );
        wait_for_export_exit(&mut term, 1);
        let output = String::from_utf8_lossy(&term.bytes);
        assert!(output.contains("Mini"), "{output}");
        for private in [ENTER, "PRIVATE", "FLAG_DATA", KEY] {
            assert!(!output.contains(private), "{output}");
        }
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let sessions = db.list_sessions().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(db.load_messages(sessions[0].id).unwrap().len(), 4);
    }
}
