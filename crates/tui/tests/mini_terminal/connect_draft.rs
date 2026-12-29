use super::*;

struct Held {
    term: Pty,
    db: SqliteRepository,
    server: MockCassetteServer,
    release: tokio::sync::oneshot::Sender<()>,
    screen: WorkbenchScreen,
}

async fn hold_connection(root: &Path, mode: &str) -> Held {
    hold_with_args(root, &[mode]).await
}

async fn hold_with_args(root: &Path, args: &[&str]) -> Held {
    let path = root.join("held.jsonl");
    fs::write(&path, "{\"status\":400}\n").unwrap();
    let (arrived, ready) = tokio::sync::oneshot::channel();
    let (release, block) = tokio::sync::oneshot::channel();
    let server = MockCassetteServer::start_with_gate(path, Some((arrived, block))).await;
    let (cmd, _) = Pty::session_fixture(root, "http://127.0.0.1:1", args, None, None, None, None);
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
    fs::write(&paths.global_config,format!(
        "[mcp.servers.PRIVATE_ENDPOINT_NAME]\ntransport='streamable_http'\nurl='{}/PRIVATE_CONNECT_PATH'\n",server.base_url()
    )).unwrap();
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let mut term = Pty::attach(cmd, false);
    if args.contains(&"--detect-emoji-width") {
        term.wait("👍🏽");
        term.wait("\x1b[6n");
        term.send(b"\x1b[3;10R");
    }
    let mut screen = WorkbenchScreen::new();
    screen.wait(&mut term, &["Connecting MCP", "Type now"]);
    tokio::time::timeout(Duration::from_secs(6), ready)
        .await
        .unwrap()
        .unwrap();
    assert!(server.recorded_requests()[0].body.contains("initialize"));
    assert_eq!(db.list_sessions().unwrap().len(), 1);
    Held {
        term,
        db,
        server,
        release,
        screen,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_connecting_mcp_accepts_early_typing_and_paste_without_sending_until_ready() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let Held {
            mut term,
            db,
            server,
            release,
            mut screen,
        } = hold_connection(dir.path(), mode).await;
        term.send(b"typed early\r");
        screen.wait(&mut term, &["typed early", "Connecting MCP"]);
        term.resize(28, 105);
        screen
            .parser
            .set_size(28.try_into().unwrap(), 105.try_into().unwrap());
        term.send(b"\x1b[200~ and paste\x1b[201~\r");
        screen.wait(&mut term, &["typed early and paste", "Connecting MCP"]);
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        release.send(()).unwrap();
        screen.check(
            &mut term,
            &[
                "typed early and paste",
                "fixture",
                "MCP server unavailable",
                "/status mcp",
            ],
            &[
                "Connecting MCP",
                "RECENT_REPLY",
                "PRIVATE_ENDPOINT_NAME",
                "PRIVATE_CONNECT_PATH",
            ],
        );
        term.send(b" again");
        screen.wait(&mut term, &["typed early and paste again"]);
        term.shutdown();
        let sessions = db.list_sessions().unwrap();
        assert_eq!(sessions.len(), 2);
        let id = sessions
            .iter()
            .find(|s| s.title != "private_title")
            .unwrap()
            .id;
        assert!(db.load_messages(id).unwrap().is_empty());
        let primary = Pty::primary(&term.bytes);
        for needle in [
            "typed early",
            "Connecting MCP",
            "MCP server",
            "PRIVATE_ENDPOINT_NAME",
            "PRIVATE_CONNECT_PATH",
        ] {
            assert!(!primary.contains(needle));
        }
        assert_eq!(
            String::from_utf8_lossy(&term.bytes).matches(ENTER).count(),
            1
        );
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_connecting_mcp_can_quit_before_any_new_session_without_waiting_for_a_server() {
    for (mode, signal) in [
        ("tui", None),
        ("mini", None),
        ("tui", Some(libc::SIGTERM)),
        ("mini", Some(libc::SIGHUP)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let Held {
            mut term,
            db,
            server,
            release,
            mut screen,
        } = hold_connection(dir.path(), mode).await;
        term.send(b"private draft");
        screen.wait(&mut term, &["private draft", "Connecting MCP"]);
        if let Some(sig) = signal {
            signal_owned_terminal(&mut term, sig);
            wait_for_export_exit(&mut term, 128 + sig);
        } else {
            term.shutdown();
        }
        assert_eq!(flags(&term.slave), term.initial);
        assert_eq!(
            String::from_utf8_lossy(&term.bytes).matches(LEAVE).count(),
            1
        );
        assert!(!Pty::primary(&term.bytes).contains("private draft"));
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert_eq!(server.request_count(), 1);
        let _ = release.send(());
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_connecting_mcp_uses_the_requested_emoji_cells_before_the_first_turn() {
    for (mode, flag) in [
        ("tui", "--wide-emoji"),
        ("mini", "--wide-emoji"),
        ("tui", "--detect-emoji-width"),
        ("mini", "--detect-emoji-width"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let Held {
            mut term,
            db,
            server,
            release,
            mut screen,
        } = hold_with_args(dir.path(), &[mode, flag]).await;
        assert_eq!(
            String::from_utf8_lossy(&term.bytes)
                .matches("\x1b[6n")
                .count(),
            usize::from(flag == "--detect-emoji-width")
        );
        term.send(b"\x1b[200~FIRST\x1b[201~");
        term.wait_for_draft_frame("FIRST");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        let start = screen.parser.screen().cursor_position();
        term.send("👍🏽".as_bytes());
        term.wait_for_draft_frame("🏽");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        assert_eq!(
            screen.parser.screen().cursor_position(),
            (start.0, start.1 + 4),
            "{mode}"
        );
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        release.send(()).unwrap();
        screen.check(
            &mut term,
            &["FIRST👍🏽", "MCP server unavailable"],
            &["Connecting MCP"],
        );
        term.send(b"\x7f!");
        screen.check(&mut term, &["FIRST!"], &["👍", "🏽"]);
        if flag == "--detect-emoji-width" {
            term.shutdown_after_width_measurement();
        } else {
            term.shutdown();
        }
        assert!(!Pty::primary(&term.bytes).contains("FIRST"));
        assert_eq!(server.request_count(), 1);
        server.shutdown().await;
    }
}
