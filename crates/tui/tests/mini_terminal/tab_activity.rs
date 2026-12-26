use super::*;

const FRAMES: &str = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏";

#[test]
fn compact_tab_preview_is_dismissed_by_focus_input_and_covered_mouse_events() {
    let root = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::from_roots(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("project"),
    );
    let command = Pty::fixture_command(
        root.path(),
        "http://127.0.0.1:1",
        &["tui"],
        None,
        None,
        None,
        None,
    );
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let chat = db.list_sessions().unwrap().pop().unwrap();
    let title = "Investigate the compact rail hover tooltip truncation across narrow panes";
    let short = "Investigate the compact rail hover tooltip truncati…";
    db.update_session_title(chat.id, title).unwrap();
    fs::write(
        paths.data_dir.join("tui-view.json"),
        serde_json::json!({
            "tab_strip":"always","vertical_tabs":true,"tab_width":5,
            "animations":false,"compact_tab_preview":true
        })
        .to_string(),
    )
    .unwrap();
    let mut term = Pty::attach(command, false);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["RECENT_REPLY", "Tabs│"]);
    term.send(b"\x1b[200~PARKED_PROMPT\x1b[201~\x0e\x1b[200~ACTIVE_PROMPT\x1b[201~");
    screen.check(
        &mut term,
        &["ACTIVE_PROMPT", " 1* │", ">2* │"],
        &["PARKED_PROMPT", "Investigate"],
    );
    let reveal = |term: &mut Pty, screen: &mut WorkbenchScreen| {
        term.send(b"\x1b[<35;3;3M");
        screen.check(
            term,
            &[short, "Tab 1 · open", "ACTIVE_PROMPT"],
            &["PARKED_PROMPT", "narrow panes"],
        );
    };
    reveal(&mut term, &mut screen);
    term.send(b"\x1b[<0;14;3M\x1b[<0;14;3m");
    screen.check(
        &mut term,
        &["ACTIVE_PROMPT", ">2* │"],
        &["PARKED_PROMPT", "Investigate"],
    );
    reveal(&mut term, &mut screen);
    term.send(b"\x1b[O");
    screen.check(
        &mut term,
        &["ACTIVE_PROMPT"],
        &["PARKED_PROMPT", "Investigate"],
    );
    term.send(b"\x1b[I");
    reveal(&mut term, &mut screen);
    term.send(b"X");
    screen.check(
        &mut term,
        &["ACTIVE_PROMPTX"],
        &["PARKED_PROMPT", "Investigate"],
    );
    term.send(b"\x1b[<0;3;3M\x1b[<0;3;3m");
    screen.check(
        &mut term,
        &["PARKED_PROMPT", "RECENT_REPLY"],
        &["ACTIVE_PROMPT"],
    );
    term.shutdown();
    assert_eq!(db.list_sessions().unwrap().len(), 2);
    assert_eq!(db.load_messages(chat.id).unwrap().len(), 4);
    let primary = Pty::primary(&term.bytes);
    for private in [
        "Investigate",
        "PARKED_PROMPT",
        "ACTIVE_PROMPT",
        "Tab 1 · open",
    ] {
        assert!(!primary.contains(private), "{private}");
    }
}

async fn pending(
    dir: &Path,
    mode: &str,
    vertical: bool,
    width: u16,
) -> (
    Pty,
    WorkbenchScreen,
    MockCassetteServer,
    tokio::sync::oneshot::Sender<()>,
) {
    let cassette = dir.join("hidden.jsonl");
    let turn = approval_cassette(
        "question",
        serde_json::json!({"questions":[{"question":"PRIVATE_BACKGROUND_QUESTION","options":[{"label":"FIRST_PRIVATE"},{"label":"SECOND_PRIVATE"}]}]}),
    );
    fs::write(
        &cassette,
        if mode == "mini" {
            turn.lines().nth(1).unwrap()
        } else {
            &turn
        },
    )
    .unwrap();
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, held) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gate(cassette, Some((arrived, held))).await;
    let cmd = Pty::fixture_command(dir, server.base_url(), &[mode], Some("1"), None, None, None);
    let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
    fs::write(
        paths.data_dir.join("tui-view.json"),
        serde_json::json!({
            "tab_strip":"always", "vertical_tabs":vertical, "tab_width":width,
            "animations":true,"mouse_capture":false
        })
        .to_string(),
    )
    .unwrap();
    let mut term = Pty::attach(cmd, false);
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["RECENT_REPLY"]);
    term.send(b"BACKGROUND_WORK\r");
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.request_count() == 0 {
        term.pump();
        assert!(Instant::now() < deadline && term.child.try_wait().unwrap().is_none());
    }
    tokio::time::timeout(Duration::from_secs(10), ready)
        .await
        .unwrap()
        .unwrap();
    (term, screen, server, release)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_tab_spinner_steps_without_input_until_the_hidden_turn_needs_attention() {
    for (vertical, width) in [(true, 5), (true, 24), (false, 24)] {
        let root = tempfile::tempdir().unwrap();
        let (mut term, mut screen, server, release) =
            pending(root.path(), "tui", vertical, width).await;
        term.send(b"\x0e\x1b[200~UNSENT_FOREGROUND\x1b[201~");
        let compact = width == 5;
        if compact {
            screen.wait(&mut term, &["UNSENT_FOREGROUND", "Tabs│", ">2*"]);
        } else {
            screen.wait(&mut term, &["UNSENT_FOREGROUND", " 2* "]);
        }
        let mut seen = String::new();
        let deadline = Instant::now() + Duration::from_secs(4);
        while seen.len() < FRAMES.len() {
            // Nothing is written to the terminal and the only server
            // response is withheld for the entire animation.
            term.pump();
            screen.parser.process(&term.bytes[screen.parsed..]);
            screen.parsed = term.bytes.len();
            let contents = screen.parser.screen().contents();
            let tab = contents.lines().nth(if vertical { 2 } else { 1 }).unwrap();
            assert!(
                tab.starts_with(" 1")
                    && (!vertical || tab.contains(" │"))
                    && contents.contains("UNSENT_FOREGROUND"),
                "{contents}"
            );
            let glyph = tab.chars().nth(if compact { 2 } else { 3 }).unwrap();
            if FRAMES.contains(glyph) && !seen.contains(glyph) {
                seen.push(glyph);
            }
            assert!(
                Instant::now() < deadline && term.child.try_wait().unwrap().is_none(),
                "{vertical}/{width} frames {seen:?}: {contents}"
            );
        }
        if compact {
            term.send(b"\x1b[O");
            screen.wait(&mut term, &[" 1~ │", "UNSENT_FOREGROUND"]);
            term.send(b"\x1b[I");
            screen.wait(&mut term, &[" 1⠋ │", "UNSENT_FOREGROUND"]);
        }
        release.send(()).unwrap();
        let waiting = if compact { " 1? │" } else { " 1 ? " };
        screen.check(
            &mut term,
            &[waiting, "UNSENT_FOREGROUND"],
            &["PRIVATE_BACKGROUND_QUESTION"],
        );
        term.send(b"X");
        screen.wait(&mut term, &[waiting, "UNSENT_FOREGROUNDX"]);
        assert_eq!(server.request_count(), 1);
        term.shutdown();
        server.shutdown().await;
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("UNSENT_FOREGROUND") && !primary.contains("BACKGROUND_WORK"));
        let output = String::from_utf8_lossy(&term.bytes);
        for label in [
            "PRIVATE_BACKGROUND_QUESTION",
            "FIRST_PRIVATE",
            "SECOND_PRIVATE",
        ] {
            assert!(!output.contains(label));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_tab_spinner_preserves_minis_foreground_only_turn_and_draft() {
    let root = tempfile::tempdir().unwrap();
    let (mut term, mut screen, server, release) = pending(root.path(), "mini", true, 5).await;
    term.send(b"\x0e\x1b[200~UNSENT_FOREGROUND\x1b[201~");
    screen.check(
        &mut term,
        &[
            "UNSENT_FOREGROUND",
            "Finish the current action or answer its prompt before changing tabs.",
        ],
        &["Tabs│", ">2*"],
    );
    release.send(()).unwrap();
    screen.check(
        &mut term,
        &["All done", "UNSENT_FOREGROUND", "ready"],
        &["Tabs│", ">2*"],
    );
    term.send(b"X");
    screen.wait(&mut term, &["UNSENT_FOREGROUNDX"]);
    assert_eq!(server.request_count(), 1);
    term.shutdown();
    server.shutdown().await;
    let paths = ConfigPaths::from_roots(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("project"),
    );
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    assert_eq!(db.list_sessions().unwrap().len(), 1);
    let primary = Pty::primary(&term.bytes);
    assert!(!primary.contains("UNSENT_FOREGROUND") && !primary.contains("BACKGROUND_WORK"));
}
