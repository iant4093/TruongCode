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
fn usage_meter_click_opens_a_private_overview_without_pinning_or_moving_the_caret() {
    use opencode_core::MessagePart;
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (mut command, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let at = db.get_session(session).unwrap().unwrap().created_at + 100;
        db.append_message(&Message::new(
            session,
            Role::Assistant,
            vec![
                MessagePart::text("METER_REPLY"),
                MessagePart::step_meta("fixture", 12, 4, 0, 0, 0.05),
            ],
            at,
        ))
        .unwrap();
        let before = db.load_messages(session).unwrap();
        command.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["METER_REPLY", "ctx <1%", "ready"]);
        let settings = paths.data_dir.join("tui-view.json");
        let saved = fs::read(&settings).ok();
        term.send(b"PRIVATE_METER_DRAFT\x1b[D");
        screen.wait(&mut term, &["PRIVATE_METER_DRAFT", "ctx <1%"]);
        let bar = screen.parser.screen().rows(0, 120).next().unwrap();
        let (prefix, _) = bar.split_once("ctx <1%").unwrap();
        let x = ratatui::text::Span::raw(prefix).width() + 1;
        term.send(format!("\x1b[<0;{x};1M\x1b[<0;{x};1m").as_bytes());
        screen.wait(
            &mut term,
            &["Session overview", "Last context", "<1%", "MCP servers"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["PRIVATE_METER_DRAFT", "ctx <1%"],
            &["Session overview", "Session usage"],
        );
        term.send(b"X");
        screen.wait(&mut term, &["PRIVATE_METER_DRAFXT"]);
        term.shutdown();
        assert_eq!(fs::read(&settings).ok(), saved);
        assert_eq!(db.load_messages(session).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "Session overview",
            "Last context",
            "PRIVATE_METER_DRAF",
            "MCP servers",
            "METER_REPLY",
        ] {
            assert!(!primary.contains(hidden), "{mode} exposed {hidden}");
        }
    }
}

#[test]
fn remapped_sidebar_opens_a_drawer_when_it_cannot_dock_without_mutating_preferences() {
    for (mode, cols) in [("tui", 100), ("mini", 140)] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        fs::write(
            paths.data_dir.join("tui-keys.json"),
            r#"{"keybinds":{"session.fork":"none","session.sidebar.toggle":"<leader>b"}}"#,
        )
        .unwrap();
        let prefs = paths.data_dir.join("tui-view.json");
        fs::write(&prefs, br#"{"sidebar":true,"sidebar_tasks_folded":true}"#).unwrap();
        let mut term = Pty::attach_with_size(cmd, false, geometry(32, cols));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(32.try_into().unwrap(), cols.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.check(
            &mut term,
            &["ready"],
            &["Session usage", "Session overview"],
        );
        let before = fs::read(&prefs).unwrap();
        term.send(b"PRIVATE_SIDE_DRAFT\x1b[D");
        screen.wait(&mut term, &["PRIVATE_SIDE_DRAFT"]);
        term.send(b"\x18b");
        screen.wait(
            &mut term,
            &["Session overview", "Session usage", "Tasks", "MCP servers"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["PRIVATE_SIDE_DRAFT"],
            &["Session overview", "Session usage"],
        );
        term.send(b"X");
        screen.wait(&mut term, &["PRIVATE_SIDE_DRAFXT"]);
        term.shutdown();
        assert_eq!(fs::read(&prefs).unwrap(), before);
        for label in [
            "Session overview",
            "Session usage",
            "MCP servers",
            "PRIVATE_SIDE_DRAF",
        ] {
            assert!(
                !Pty::primary(&term.bytes).contains(label),
                "{mode} exposed {label}"
            );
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

#[test]
fn terminal_sidebar_task_preview_is_private_scoped_and_retires_at_the_first_key() {
    use opencode_core::MessagePart;
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let (mut command, session) =
        Pty::session_fixture(dir, "http://127.0.0.1:1", &["tui"], None, None, None, None);
    let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
    fs::write(
        paths.data_dir.join("tui-keys.json"),
        r#"{"keybinds":{"session.fork":"none","session.sidebar.toggle":"<leader>b"}}"#,
    )
    .unwrap();
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let at = db.get_session(session).unwrap().unwrap().created_at + 200;
    let plan = serde_json::json!({"todos":[
        {"id":"PRIVATE_TASK_ONE","content":"Write the changelog","status":"completed"},
        {"id":"PRIVATE_TASK_TWO","content":"Tag the release","status":"in_progress"},
        {"id":"PRIVATE_TASK_THREE","content":"Announce it","status":"pending"},
    ]});
    for (when, who, part) in [
        (
            at,
            Role::Assistant,
            MessagePart::tool_call("plan", "todowrite", plan),
        ),
        (
            at + 1,
            Role::Tool,
            MessagePart::tool_result("plan", "todowrite", "PRIVATE_OUTPUT", false, false),
        ),
        (
            at + 2,
            Role::Assistant,
            MessagePart::text("RELEASE_PLAN_READY"),
        ),
    ] {
        db.append_message(&Message::new(session, who, vec![part], when))
            .unwrap();
    }
    let saved = db.load_messages(session).unwrap();
    command.args(["-s", &session.to_string()]);
    let mut term = Pty::attach_with_size(command, false, geometry(35, 140));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(35.try_into().unwrap(), 140.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.wait(&mut term, &["RELEASE_PLAN_READY"]);
    term.send(b"KEPT_DRAFT\x18b");
    screen.check(
        &mut term,
        &["Show task labels", "Tasks · 1 of 3 complete", "KEPT_DRAFT"],
        &["Write the changelog", "Tag the release", "Announce it"],
    );
    let (x, y) = screen
        .parser
        .screen()
        .rows(0, 140)
        .enumerate()
        .find_map(|(y, row)| {
            row.split_once("Show task labels")
                .map(|(lead, _)| (ratatui::text::Span::raw(lead).width() + 1, y + 1))
        })
        .unwrap();
    term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
    screen.wait(
        &mut term,
        &[
            "Hide task labels",
            "[x] Write the changelog",
            "[>] Tag the release",
            "[ ] Announce it",
            "View server status",
            "KEPT_DRAFT",
        ],
    );
    term.send(b"!");
    screen.check(
        &mut term,
        &["Show task labels", "KEPT_DRAFT!"],
        &["Write the changelog", "Tag the release", "Announce it"],
    );
    term.shutdown();
    let public = Pty::primary(&term.bytes);
    for private in ["KEPT_DRAFT", "changelog", "Announce it", "Tag the release"] {
        assert!(!public.contains(private));
    }
    let raw = String::from_utf8_lossy(&term.bytes);
    assert!(!raw.contains("PRIVATE_TASK") && !raw.contains("PRIVATE_OUTPUT"));
    assert_eq!(db.load_messages(session).unwrap(), saved);
}
