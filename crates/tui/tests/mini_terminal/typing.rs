use super::*;

fn viewport(rows: u16, parsed: usize) -> WorkbenchScreen {
    WorkbenchScreen {
        parser: vt100::Parser::new(rows.try_into().unwrap(), 60.try_into().unwrap(), 0),
        parsed,
    }
}

#[track_caller]
fn wait_for_prompt(screen: &mut WorkbenchScreen, term: &mut Pty, first: usize, lines: &[&str]) {
    // The same text can be visible before the last backspace moves the
    // prompt down. Wait for its exact rows in the private frame.
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        screen.parser.process(&term.bytes[screen.parsed..]);
        screen.parsed = term.bytes.len();
        let text = screen.parser.screen().contents();
        let rows: Vec<_> = text.lines().map(str::trim).collect();
        if rows.get(first..first + lines.len()) == Some(lines) {
            return;
        }
        assert!(
            Instant::now() < deadline && term.child.try_wait().unwrap().is_none(),
            "Expected {lines:?} at {first}:\n{text}"
        );
        term.pump();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mini_typing_reflows_six_visible_lines_and_shrinks_after_one_send() {
    let root = tempfile::tempdir().unwrap();
    let cassette = root.path().join("typing.jsonl");
    let reply = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
        .lines()
        .nth(3)
        .unwrap()
        .replace("All done", "Three lines read.");
    fs::write(&cassette, format!("{reply}\n")).unwrap();
    let server = MockCassetteServer::start(cassette).await;
    let cmd = Pty::fixture_command(
        root.path(),
        server.base_url(),
        &["mini"],
        None,
        None,
        None,
        None,
    );
    let mut term = Pty::attach_with_size(cmd, false, geometry(20, 60));
    let mut screen = viewport(20, 0);
    screen.wait(&mut term, &["RECENT_REPLY", "Ask or type /"]);
    term.send(b"one\x1b[13;2utwo\x1b[13;2uthree");
    screen.wait(&mut term, &["› one", "three"]);
    let three = ["› one", "two", "three"];
    wait_for_prompt(&mut screen, &mut term, 16, &three);
    term.send(b"\x1b[13;2u4\x1b[13;2u5\x1b[13;2u6\x1b[13;2u7");
    let six = ["› two", "three", "4", "5", "6", "7"];
    screen.check(&mut term, &["› two", "  7"], &["› one"]);
    wait_for_prompt(&mut screen, &mut term, 13, &six);
    screen = viewport(5, term.bytes.len());
    term.resize(5, 60);
    screen.wait(&mut term, &["› 5", "  7"]);
    wait_for_prompt(&mut screen, &mut term, 1, &["› 5", "6", "7"]);
    screen = viewport(20, term.bytes.len());
    term.resize(20, 60);
    screen.wait(&mut term, &["› two", "  7", "RECENT_REPLY"]);
    wait_for_prompt(&mut screen, &mut term, 13, &six);
    assert_eq!(server.request_count(), 0);
    term.send(&[0x7f; 8]);
    screen.check(&mut term, &["› one", "three"], &["› two", "  7"]);
    wait_for_prompt(&mut screen, &mut term, 16, &three);
    term.send(b"\r");
    screen.wait(
        &mut term,
        &["Three lines read.", "Done ·", "● ready", "Ask or type /"],
    );
    let text = screen.parser.screen().contents();
    assert!(
        text.lines().nth(18).unwrap().contains("Ask or type /"),
        "{text}"
    );
    term.shutdown();
    let requests = server.recorded_requests();
    assert_eq!(requests.len(), 1);
    let json = requests[0].json();
    let message = json["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(message["content"][0]["text"], "one\ntwo\nthree");
    let primary = Pty::primary(&term.bytes);
    for private in ["› one", "› two", "three", "Three lines read."] {
        assert!(!primary.contains(private), "{primary:?}");
    }
    server.shutdown().await;
}
