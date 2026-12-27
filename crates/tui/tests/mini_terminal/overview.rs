use super::*;
#[test]
fn terminal_session_overview_stays_private_and_restores_the_caret_in_both_layouts() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let url = "http://127.0.0.1:1";
        let mut term = if mini {
            Pty::launch(root.path(), url, &["--no-replay"])
        } else {
            Pty::launch_mode(root.path(), url, &["tui"], None, None)
        };
        term.wait(if mini {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        });
        term.send(b"PRIVATE_OVERVIEW_DRAFT\x1b[D");
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["PRIVATE_OVERVIEW_DRAFT"]);
        term.send(b"\x18=");
        screen.wait(
            &mut term,
            &[
                "Session overview",
                "Session usage",
                "MCP servers",
                "Esc close",
            ],
        );
        term.send(b"\x1b[200~/clear\x1b[201~\x1b");
        screen.check(
            &mut term,
            &["PRIVATE_OVERVIEW_DRAFT"],
            &["Session overview", "Session usage"],
        );
        term.send(b"X");
        screen.wait(&mut term, &["PRIVATE_OVERVIEW_DRAFXT"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "Session overview",
            "Session usage",
            "MCP servers",
            "PRIVATE_OVERVIEW_DRAF",
        ] {
            assert!(!primary.contains(hidden), "{hidden}");
        }
    }
}

#[test]
fn terminal_overview_can_open_read_only_servers_or_tasks_without_using_the_composer() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let mut term = Pty::launch_mode(root.path(), "http://127.0.0.1:1", &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"SIDEBAR_DRAFT\x1b[D");
        screen.wait(&mut term, &["SIDEBAR_DRAFT"]);
        for (key, visible) in [(b"m", "MCP status"), (b"t", "No tasks in this chat.")] {
            term.send(b"\x18=");
            screen.wait(&mut term, &["Session overview", "t Tasks", "m Servers"]);
            term.send(key);
            screen.check(&mut term, &[visible], &["Session overview", "Ctrl+D"]);
            term.send(b"\x1b");
            screen.check(&mut term, &["SIDEBAR_DRAFT"], &[visible]);
        }
        term.send(b"X");
        screen.wait(&mut term, &["SIDEBAR_DRAFXT"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "Session overview",
            "MCP status",
            "No tasks in this chat.",
            "SIDEBAR_DRAF",
        ] {
            assert!(!primary.contains(hidden), "{hidden}");
        }
    }
}

#[test]
fn terminal_sidebar_respects_the_leader_binding_and_folds_only_the_clicked_section() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", &["tui"], None, None, None, None);
    let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
    fs::write(
        paths.data_dir.join("tui-keys.json"),
        r#"{"keybinds":{"session.fork":"none","session.sidebar.toggle":"<leader>b"}}"#,
    )
    .unwrap();
    let mut term = Pty::attach_with_size(cmd, false, geometry(35, 140));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(35.try_into().unwrap(), 140.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.wait(&mut term, &["RECENT_REPLY"]);
    term.send(b"KEPT_TEXT\x18b");
    screen.wait(
        &mut term,
        &[
            "Session usage",
            "MCP servers",
            "No configured servers",
            "View tasks",
            "KEPT_TEXT",
        ],
    );
    let click = |term: &mut Pty, screen: &WorkbenchScreen, label: &str| {
        let (x, y) = screen
            .parser
            .screen()
            .rows(0, 140)
            .enumerate()
            .find_map(|(y, row)| {
                row.split_once(label)
                    .map(|(prefix, _)| (ratatui::text::Span::raw(prefix).width() + 1, y + 1))
            })
            .unwrap();
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
    };
    click(&mut term, &screen, "MCP servers");
    screen.check(
        &mut term,
        &["▸ MCP servers", "View tasks", "KEPT_TEXT"],
        &["No configured servers", "View server status"],
    );
    click(&mut term, &screen, "MCP servers");
    screen.wait(&mut term, &["No configured servers", "View server status"]);
    click(&mut term, &screen, "View server status");
    screen.wait(&mut term, &["MCP status", "Read-only"]);
    term.send(b"\x1b");
    screen.check(&mut term, &["KEPT_TEXT", "Session usage"], &["MCP status"]);
    term.send(b"\x18b");
    screen.check(&mut term, &["KEPT_TEXT"], &["Session usage", "MCP servers"]);
    term.shutdown();
    let primary = Pty::primary(&term.bytes);
    assert!(!primary.contains("MCP servers") && !primary.contains("KEPT_TEXT"));
}
