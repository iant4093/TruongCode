use super::*;
use opencode_core::MessagePart;
use ratatui::text::Span;

const MODEL: &str = "demo/the-coding-model-with-a-long-label";

fn seed(paths: &ConfigPaths) {
    let db = SqliteRepository::open(database_path(paths)).unwrap();
    let row = db
        .create_session(
            &NewSession::new(normalize_path(&paths.workspace_root), "test")
                .with_title("PRIVATE_TITLE"),
        )
        .unwrap();
    let time = 946_684_800_000;
    for (model, tool, price) in [
        (MODEL, "read", 0.125),
        ("BAD\x1b]2;DO_NOT_PRINT\x07", "evil\u{202e}hidden", 0.01),
    ] {
        db.append_message(&Message::new(
            row.id,
            Role::Assistant,
            vec![
                MessagePart::text("PRIVATE_REPLY"),
                MessagePart::step_meta(model, u32::MAX, 30, 20, 4, price),
                MessagePart::tool_call(tool, tool, serde_json::json!({"q":"PRIVATE_QUERY"})),
            ],
            time,
        ))
        .unwrap();
        db.append_message(&Message::new(
            row.id,
            Role::Tool,
            vec![MessagePart::tool_result(
                tool,
                tool,
                "PRIVATE_RESULT",
                false,
                false,
            )],
            time,
        ))
        .unwrap();
    }
}

fn run(root: &Path, paths: &ConfigPaths, columns: u16, args: &[&str], status: i32) -> String {
    let cmd = export_command(root, &paths.workspace_root, args);
    let mut term = Pty::attach_at_width(cmd, false, columns);
    wait_for_export_exit(&mut term, status);
    let text = String::from_utf8(term.bytes.clone())
        .unwrap()
        .replace("\r\n", "\n");
    assert!(!text
        .chars()
        .any(|ch| (ch.is_control() && ch != '\n') || ch == '\u{202e}'));
    for hidden in ["PRIVATE_", "DO_NOT_PRINT", "hidden"] {
        assert!(!text.contains(hidden), "{text}");
    }
    text
}

fn assert_fits(text: &str, width: u16) {
    for line in text.lines() {
        assert!(
            Span::raw(line).width() <= usize::from(width),
            "{width} columns, got {line:?}"
        );
    }
}

#[test]
fn stats_breakdowns_stack_metrics_only_when_they_cross_the_terminal_edge() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    for flag in ["--full", "--models", "--tools", "--cost"] {
        let args = ["stats", "--year", "2000", flag];
        let wide = run(root.path(), &paths, 120, &args, 0);
        let narrow = run(root.path(), &paths, 60, &args, 0);
        assert_fits(&wide, 120);
        assert_fits(&narrow, 60);
        for shown in [&wide, &narrow] {
            assert!(shown.contains("[other]"));
            assert!(shown.contains("8589934590 input"));
            assert!(shown.contains("Recorded cost · $0.135000"));
            assert_eq!(shown.contains("Models · showing 2 of 2"), flag != "--tools");
            assert_eq!(
                shown.contains("Tools · showing 2 of 2"),
                matches!(flag, "--tools" | "--full")
            );
            assert_eq!(
                shown.contains("4294967295 in"),
                matches!(flag, "--models" | "--full")
            );
            assert_eq!(
                shown.contains("$0.125000"),
                matches!(flag, "--cost" | "--full")
            );
            assert_eq!(shown.contains(MODEL), flag != "--tools");
        }
        if matches!(flag, "--full" | "--models") {
            assert!(
                wide.contains(&format!("  {MODEL} · 1 steps · 4294967295 in")),
                "{wide}"
            );
            assert!(
                narrow.contains(&format!("  {MODEL} · 1 steps\n    4294967295 in")),
                "{narrow}"
            );
        }
        if matches!(flag, "--full" | "--tools") {
            assert!(
                narrow.contains("  read · 1\n    1 succeeded · 0 failed · 0 unfinished"),
                "{narrow}"
            );
            assert!(wide
                .contains("  read · 1 · 1 succeeded · 0 failed · 0 unfinished · 100.0% success"));
        }
    }
}

#[test]
fn stats_targets_calendar_and_unknown_geometry_stay_readable_and_json_is_unwrapped() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    let args = [
        "stats",
        "--since",
        "2000-01-01",
        "--until",
        "2000-12-31",
        "--token-target",
        "9999999999",
        "--cost-target",
        "0.135",
    ];
    for width in [0, 14, 50, 60, 120] {
        let text = run(root.path(), &paths, width, &args, 0);
        assert_fits(&text, if width == 0 { 80 } else { width });
        if width == 50 {
            assert!(text.contains("Replies by day · last 46 weeks"));
            assert!(text.contains("9999999999"));
            assert!(text.contains("$0.135000"));
        }
    }
    let json_args = ["stats", "--year", "2000", "--full", "--json"];
    let json = run(root.path(), &paths, 50, &json_args, 0);
    let piped = export_command(root.path(), &paths.workspace_root, &json_args)
        .output()
        .unwrap();
    assert!(piped.status.success());
    assert_eq!(json.as_bytes(), piped.stdout);
    assert_eq!(json.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).unwrap()["tool_calls"],
        2
    );
    let error = run(
        root.path(),
        &paths,
        60,
        &["stats", "--since", "2000-02-30", "--full"],
        1,
    );
    assert!(!error.contains("Usage ·"));
    assert!(
        error.contains("date") || error.contains("--since"),
        "{error}"
    );
}

#[test]
fn narrow_stats_identify_empty_tools_without_implying_missing_results() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    for columns in [12, 20, 60] {
        let text = run(
            root.path(),
            &paths,
            columns,
            &["stats", "--tools", "--year", "2000"],
            0,
        );
        assert_fits(&text, columns);
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words.contains("No tool calls recorded."));
        assert!(!words.contains("unavailable") && !words.contains("incomplete"));
    }
}

#[test]
fn narrow_limited_tool_totals_fit_without_revealing_hidden_rows() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    for columns in [12, 20, 50, 120] {
        let text = run(
            root.path(),
            &paths,
            columns,
            &["stats", "--tools", "--year", "2000", "--limit", "1"],
            0,
        );
        assert_fits(&text, columns);
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words.contains("2 finished calls"));
        assert!(words.contains("0 cancelled"));
        assert!(words.ends_with("0 unfinished +1 more tool"));
        let tools = words.split_once("Tools").unwrap().1;
        assert!(tools.contains("[other]") && !tools.contains("read"));
    }
}

#[test]
fn narrow_cost_views_report_incomplete_spend_without_leaking_or_recounting_hidden_rows() {
    let root = tempfile::tempdir().unwrap();
    let paths = export_workspace(root.path());
    seed(&paths);
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    let row = db
        .create_session(&NewSession::new(
            normalize_path(&paths.workspace_root),
            "base",
        ))
        .unwrap();
    for parts in [
        vec![MessagePart::step_meta("unpriced", 1, 1, 0, 0, 0.0)],
        vec![
            MessagePart::step_meta("PRIVATE_MODEL", 1, 1, 0, 0, 99.0),
            MessagePart::step_meta("PRIVATE_MODEL", 1, 1, 0, 0, 99.0),
        ],
    ] {
        db.append_message(&Message::new(
            row.id,
            Role::Assistant,
            parts,
            946_684_800_000,
        ))
        .unwrap();
    }
    drop(db);
    for flag in ["--cost", "--models"] {
        for columns in [12, 20, 50, 120] {
            let text = run(
                root.path(),
                &paths,
                columns,
                &["stats", flag, "--year", "2000", "--limit", "1"],
                0,
            );
            assert_fits(&text, columns);
            let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
            for expected in [
                "$0.135000",
                "Missing or ambiguous step reports",
                "pricing unconfirmed",
                "+2 more models",
            ] {
                assert!(words.contains(expected), "{text}");
            }
            for hidden in ["target", "unpriced", "$99", "Tools", "Tool outcomes"] {
                assert!(!text.contains(hidden), "{text}");
            }
        }
    }
}

#[test]
fn historical_stats_cover_missing_and_tiny_prices_on_both_private_screens() {
    for mini in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let args: &[&str] = if mini {
            &["mini", "--scrollback", "--no-replay"]
        } else {
            &["tui"]
        };
        let command = Pty::fixture_command(
            root.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            canonicalize_workspace(&root.path().join("project")).unwrap(),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let row = db
            .create_session(&NewSession::new(
                normalize_path(&paths.workspace_root),
                "fixture",
            ))
            .unwrap();
        // The fixture's two older replies have no usage metadata.
        for parts in [
            vec![MessagePart::step_meta("fixture", 4, 2, 0, 0, 1e-8)],
            vec![MessagePart::step_meta("PRIVATE_ROUTE", 0, 0, 0, 0, 0.0)],
            vec![
                MessagePart::step_meta("fixture", 17, 2, 0, 0, 90.0),
                MessagePart::step_meta("fixture", 17, 2, 0, 0, 99.0),
            ],
        ] {
            db.append_message(&Message::new(row.id, Role::Assistant, parts, 1))
                .unwrap();
        }
        drop(db);
        let mut term = Pty::attach_with_size(command, false, geometry(40, 50));
        term.wait(if mini {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        });
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(40.try_into().unwrap(), 50.try_into().unwrap(), 0),
            parsed: 0,
        };
        term.send(b"/stats all\r");
        screen.check(
            &mut term,
            &[
                "Workspace statistics",
                "Recorded estimate <$0.00001 · partial",
                "Missing or ambiguous step reports · 3",
                "Requests with unconfirmed prices · 1",
                "Requests without token counts · 1",
                "Other models",
                "unreported",
            ],
            &["PRIVATE_ROUTE", "RECENT_REPLY", "$99", "$90", "$0.00000"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &[if mini {
                "Scrollback on"
            } else {
                "RECENT_REPLY"
            }],
            &["Workspace statistics"],
        );
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for label in [
            "Recorded estimate",
            "unconfirmed prices",
            "Other models",
            "Workspace statistics",
        ] {
            assert!(!public.contains(label), "exposed {label}");
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_ROUTE"));
    }
}

#[test]
fn chat_usage_keeps_tiny_and_unpriced_step_labels_private_in_both_terminal_layouts() {
    for mini in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let args: &[&str] = if mini {
            &["mini", "--scrollback", "--replay-limit", "2"]
        } else {
            &["tui"]
        };
        let (mut command, _) = Pty::session_fixture(
            root.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            canonicalize_workspace(&root.path().join("project")).unwrap(),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        // Keep the standard fixture's private transcript in a separate chat.
        let id = db
            .create_session(&NewSession::new(
                normalize_path(&paths.workspace_root),
                "fixture",
            ))
            .unwrap()
            .id;
        command.args(["-s", &id.to_string()]);
        for (reply, price) in [("OLDER_STEP", 0.0), ("LATEST_STEP", 1e-8)] {
            db.append_message(&Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::text(reply),
                    MessagePart::step_meta("fixture", 12, 4, 0, 0, price),
                ],
                opencode_core::now_millis(),
            ))
            .unwrap();
        }
        drop(db);
        let mut term = Pty::attach(command, false);
        term.wait(if mini { "Scrollback on" } else { "LATEST_STEP" });
        let mut screen = WorkbenchScreen::new();
        term.send(b"/usage history\r");
        screen.check(
            &mut term,
            &["Step usage", "<$0.0001", "unpriced"],
            &["$0.0000", "private_question"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &[if mini { "Scrollback on" } else { "LATEST_STEP" }],
            &["Step usage"],
        );
        if !mini {
            term.send(b"/usage\r");
            screen.check(
                &mut term,
                &[
                    "Last step",
                    "<$0.00001",
                    "1 step without a reported price",
                    "partial cost",
                ],
                &["$0.00000", "Step usage"],
            );
        }
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [
            "Step usage",
            "unpriced",
            "without a reported price",
            "partial cost",
            "<$0.0001",
        ] {
            assert!(!public.contains(private), "exposed {private}");
        }
    }
}

#[test]
fn stats_token_display_reflows_on_a_real_terminal_and_never_enters_scrollback() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cmd = Pty::fixture_command(
            root,
            "http://127.0.0.1:1",
            &[mode, "--color=always"],
            None,
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let owner = db.list_sessions().unwrap().pop().unwrap();
        db.append_message(&Message::new(
            owner.id,
            Role::Assistant,
            vec![
                MessagePart::text("STATS_SAMPLE"),
                MessagePart::step_meta("fixture", 1_234_500, 67, 0, 0, 12.5),
            ],
            opencode_core::now_millis(),
        ))
        .unwrap();
        drop(db);
        let mut term = Pty::attach_with_size(cmd, false, geometry(30, 120));
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["STATS_SAMPLE"]);
        term.send(b"/stats all\r");
        let digits = "▄█   ▀▀█ ▀▀█ █ █  █▀▀ █▀▀ ▀▀█";
        let amount = "1234567 tokens · recorded only";
        screen.check(
            &mut term,
            &[
                digits,
                amount,
                "Replies",
                "Best streak",
                "Less",
                "More",
                "Recorded estimate $12.50000",
            ],
            &["STATS_SAMPLE"],
        );
        term.resize(22, 66);
        screen
            .parser
            .set_size(22.try_into().unwrap(), 66.try_into().unwrap());
        screen.check(
            &mut term,
            &[amount, "Best streak"],
            &[digits, "Less", "STATS_SAMPLE"],
        );
        term.resize(30, 120);
        screen
            .parser
            .set_size(30.try_into().unwrap(), 120.try_into().unwrap());
        screen.wait(&mut term, &[digits, amount, "Less"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["STATS_SAMPLE"],
            &[digits, amount, "Workspace statistics"],
        );
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for private in [
            digits,
            amount,
            "Workspace statistics",
            "Recorded estimate",
            "1234567",
        ] {
            assert!(!primary.contains(private), "{private}");
        }
    }
}

#[test]
fn launch_targets_show_the_active_chat_and_never_persist_in_the_transcript() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let args = [
            if mini { "mini" } else { "tui" },
            "--cost-target",
            "0.50",
            "--token-target",
            "16",
        ];
        let (mut command, _) = Pty::session_fixture(
            root.path(),
            "http://127.0.0.1:1",
            &args,
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            canonicalize_workspace(&root.path().join("project")).unwrap(),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let id = db
            .create_session(&NewSession::new(
                normalize_path(&paths.workspace_root),
                "fixture",
            ))
            .unwrap()
            .id;
        command.args(["-s", &id.to_string()]);
        db.append_message(&Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::text("RECORDED_USAGE"),
                MessagePart::step_meta("fixture", 12, 4, 0, 0, 0.125),
            ],
            opencode_core::now_millis(),
        ))
        .unwrap();
        let mut term = Pty::attach_with_size(command, false, geometry(40, 112));
        term.wait_for_draft_frame("RECORDED_USAGE");
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(40.try_into().unwrap(), 112.try_into().unwrap(), 0),
            parsed: 0,
        };
        term.send(b"/usage\r");
        let expected = if mini {
            "Cost target $0.5 · Displayed only"
        } else {
            "Cost target $0.5 · $0.375 left"
        };
        screen.check(
            &mut term,
            &[
                "Local targets · advisory only",
                expected,
                "Token target 16 · Reached",
            ],
            &["PRIVATE_"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap().len(), 1);
        assert!(!Pty::primary(&term.bytes).contains("Local targets"));
    }
}
