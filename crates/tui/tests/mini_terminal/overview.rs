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
fn overview_links_use_only_the_painted_tasks_and_servers_footer_in_each_private_layout() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let mut term = Pty::launch_mode(root.path(), "http://127.0.0.1:1", &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", "ready"]);
        term.send(b"PRIVATE_LINK_DRAFT\x1b[D");
        screen.wait(&mut term, &["PRIVATE_LINK_DRAFT"]);
        for (label, visible) in [
            ("m Servers", "MCP status"),
            ("t Tasks", "No tasks in this chat."),
        ] {
            term.send(b"\x18=");
            screen.wait(&mut term, &["Session overview", "t Tasks", "m Servers"]);
            let (x, y) = screen
                .parser
                .screen()
                .rows(0, 120)
                .enumerate()
                .find_map(|(row, line)| {
                    line.split_once(label)
                        .map(|(prefix, _)| (ratatui::text::Span::raw(prefix).width() + 1, row + 1))
                })
                .unwrap();
            term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
            screen.check(&mut term, &[visible], &["Session overview", "Ctrl+D"]);
            term.send(b"\x1b");
            screen.check(&mut term, &["PRIVATE_LINK_DRAFT"], &[visible]);
        }
        term.send(b"X");
        screen.wait(&mut term, &["PRIVATE_LINK_DRAFXT"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for label in [
            "Session overview",
            "MCP status",
            "No tasks in this chat.",
            "PRIVATE_LINK_DRAF",
        ] {
            assert!(!primary.contains(label), "{mode} exposed {label}");
        }
    }
}

#[test]
fn usage_scope_distinguishes_the_private_mini_replay_tail_from_the_whole_chat() {
    use opencode_core::MessagePart;
    for (mini, complete) in [(false, false), (true, false), (false, true)] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let args: &[&str] = if mini {
            &["mini", "--replay-limit", "1"]
        } else {
            &["tui"]
        };
        let (mut cmd, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", args, None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        // The original restored chat has two earlier replies with no
        // usage receipts. Also exercise the exact same reported totals
        // on a separate chat whose entire history is accounted for.
        let session = if complete {
            let workspace = db.get_session(session).unwrap().unwrap().workspace_path;
            db.create_session(&NewSession::new(workspace, "fixture").with_title("Accounted"))
                .unwrap()
                .id
        } else {
            session
        };
        let time = db.get_session(session).unwrap().unwrap().created_at + 100;
        for (at, label, input, price) in [
            (time, "PRIVATE_OLD_USAGE", 92, 0.0),
            (time + 1, "PRIVATE_LATEST_USAGE", 12, 0.05),
        ] {
            db.append_message(&Message::new(
                session,
                Role::Assistant,
                vec![
                    MessagePart::text(label),
                    MessagePart::step_meta("fixture", input, 4, 0, 8, price),
                ],
                at,
            ))
            .unwrap();
        }
        let before = db.load_messages(session).unwrap();
        cmd.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["PRIVATE_LATEST_USAGE", "ready"]);
        term.send(b"RETAIN_DRAFT");
        screen.wait(&mut term, &["RETAIN_DRAFT"]);
        term.send(b"\x18=");
        screen.wait(
            &mut term,
            &[
                "Session overview",
                "Last context     <1% · 24 tok",
                "Cache read       0% · no hits",
            ],
        );
        if mini {
            screen.check(
                &mut term,
                &[
                    "Session usage · displayed only",
                    "Displayed        tok 24",
                    "Tracked cost     $0.0500",
                ],
                &["PRIVATE_OLD_USAGE", "tok 128", "$0.0500 partial"],
            );
        } else if complete {
            screen.check(
                &mut term,
                &[
                    "Total            tok 128",
                    "Tracked cost     $0.0500 partial",
                ],
                &["displayed only", "incomplete", "tok ≥128"],
            );
        } else {
            screen.check(
                &mut term,
                &[
                    "Session usage · incomplete",
                    "Recorded         tok ≥128",
                    "Tracked cost     $0.0500 partial",
                ],
                &["displayed only", "Total            tok 128"],
            );
        }
        term.send(b"\x1b");
        screen.check(&mut term, &["RETAIN_DRAFT"], &["Session overview"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "PRIVATE_",
            "Session overview",
            "Tracked cost",
            "RETAIN_DRAFT",
        ] {
            assert!(!primary.contains(hidden), "{hidden}");
        }
        assert_eq!(db.load_messages(session).unwrap(), before);
    }
}

#[test]
fn status_cost_remains_qualified_across_resizes_without_leaking_to_primary_or_mini() {
    use opencode_core::MessagePart;
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (mut cmd, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let at = db.get_session(session).unwrap().unwrap().created_at + 100;
        for (offset, cost) in [(0, 0.0), (1, 0.2501)] {
            db.append_message(&Message::new(
                session,
                Role::Assistant,
                vec![
                    MessagePart::text("PRICE_REPLY"),
                    MessagePart::step_meta("fixture", 10, 2, 0, 0, cost),
                ],
                at + offset,
            ))
            .unwrap();
        }
        let before = db.load_messages(session).unwrap();
        cmd.args(["-s", &session.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["PRICE_REPLY", "ready"]);
        term.send(b"RETAIN_PRICE");
        screen.wait(&mut term, &["RETAIN_PRICE"]);
        let price = "partial $0.2501";
        let mut shown = false;
        let mut hidden = false;
        for (pass, cols) in [120_u16, 68, 72, 82, 120].into_iter().enumerate() {
            if pass != 0 {
                screen = WorkbenchScreen {
                    parser: vt100::Parser::new(30.try_into().unwrap(), cols.try_into().unwrap(), 0),
                    parsed: term.bytes.len(),
                };
                term.resize(30, cols);
                screen.wait(&mut term, &["RETAIN_PRICE", "ready"]);
            }
            let header = screen.parser.screen().rows(0, cols).next().unwrap();
            if mode == "tui" && cols == 120 {
                assert!(header.contains(price), "{header}");
                shown = true;
            } else if mode == "mini" || !header.contains(price) {
                assert!(
                    !header.contains("partial") && !header.contains('$'),
                    "{header}"
                );
                hidden = true;
            }
        }
        assert!(hidden);
        assert_eq!(shown, mode == "tui");
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for private in [price, "RETAIN_PRICE", "PRICE_REPLY"] {
            assert!(!primary.contains(private), "{mode} exposed {private}");
        }
        assert_eq!(db.load_messages(session).unwrap(), before);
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

#[test]
fn terminal_sidebar_server_labels_leave_no_saved_setting_and_retire_at_the_next_key() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", &["tui"], None, None, None, None);
    let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
    fs::create_dir_all(&paths.global_config_dir).unwrap();
    let global="[mcp.servers.office-data]\ntransport='stdio'\nenabled=false\ncommand='PRIVATE_SERVER_BIN'\n";
    fs::write(&paths.global_config, global).unwrap();
    let view = paths.data_dir.join("tui-view.json");
    fs::write(&view, br#"{"sidebar":true}"#).unwrap();
    let mut term = Pty::attach_with_size(cmd, false, geometry(35, 140));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(35.try_into().unwrap(), 140.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.check(
        &mut term,
        &["RECENT_REPLY", "Show server labels", "View server status"],
        &["office-data", "PRIVATE_SERVER_BIN"],
    );
    let (x, y) = screen
        .parser
        .screen()
        .rows(0, 140)
        .enumerate()
        .find_map(|(y, row)| {
            row.split_once("Show server labels")
                .map(|(lead, _)| (ratatui::text::Span::raw(lead).width() + 1, y + 1))
        })
        .unwrap();
    term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
    screen.check(
        &mut term,
        &["Hide server labels", "Disabled  · office-data"],
        &["PRIVATE_SERVER_BIN"],
    );
    term.send(b"KEEP_DRAFT");
    screen.check(
        &mut term,
        &["Show server labels", "KEEP_DRAFT"],
        &["office-data", "PRIVATE_SERVER_BIN"],
    );
    term.shutdown();
    let primary = Pty::primary(&term.bytes);
    assert!(
        !primary.contains("office-data")
            && !primary.contains("server labels")
            && !primary.contains("KEEP_DRAFT")
    );
    assert_eq!(fs::read_to_string(&paths.global_config).unwrap(), global);
    assert_eq!(fs::read(view).unwrap(), br#"{"sidebar":true}"#);
}

#[test]
fn first_chat_sidebar_opens_model_and_agent_menus_without_sending_the_draft() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let (cmd, _) =
        Pty::session_fixture(dir, "http://127.0.0.1:1", &["tui"], None, None, None, None);
    let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
    fs::write(paths.data_dir.join("tui-view.json"), r#"{"sidebar":true}"#).unwrap();
    let mut term = Pty::attach_with_size(cmd, false, geometry(35, 140));
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(35.try_into().unwrap(), 140.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.check(
        &mut term,
        &["Getting started", "Ctrl+A in Models opens Connect."],
        &["RECENT_REPLY"],
    );
    term.send(b"KEPT_SETUP_DRAFT");
    for (label, opened) in [
        ("/model   Choose", "switch model · current fixture"),
        ("/agent   Choose", "agent · current build"),
    ] {
        screen.wait(&mut term, &[label, "Getting started", "KEPT_SETUP_DRAFT"]);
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
        screen.wait(&mut term, &[opened]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Getting started", "KEPT_SETUP_DRAFT"],
            &[opened],
        );
    }
    term.shutdown();
    let primary = Pty::primary(&term.bytes);
    assert!(!primary.contains("Getting started") && !primary.contains("KEPT_SETUP_DRAFT"));
}
