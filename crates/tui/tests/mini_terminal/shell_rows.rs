use super::*;

fn check_shell_rows(args: &[&str], rows: u16, cols: u16, prompt: &str, command_line: &str) {
    let root = tempfile::tempdir().unwrap();
    let (mut command, _) = Pty::session_fixture(
        root.path(),
        "http://127.0.0.1:1",
        args,
        None,
        None,
        None,
        None,
    );
    command
        .env("TERM", "xterm-kitty")
        .env("TERM_PROGRAM", "kitty");

    // Seed the emulator, never the child's stdin. Its primary grid and
    // cursor must survive the complete startup and shutdown stream.
    let preface = format!("$ ls\r\nalpha  beta  gamma\r\n$ {command_line}\r\n");
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(rows.try_into().unwrap(), cols.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.parser.process(preface.as_bytes());
    let primary = screen.parser.screen().contents();
    let cursor = screen.parser.screen().cursor_position();
    assert_eq!(cursor, (3, 0));
    assert_eq!(
        primary
            .lines()
            .take(3)
            .map(str::trim_end)
            .collect::<Vec<_>>(),
        ["$ ls", "alpha  beta  gamma", &format!("$ {command_line}")]
    );
    let mut term = Pty::attach_with_size(command, false, geometry(rows, cols));
    screen.check(
        &mut term,
        &[prompt, "● ready"],
        &["RECENT_REPLY", "alpha  beta  gamma"],
    );
    assert!(screen.parser.screen().alternate_screen());
    term.shutdown();
    screen.parser.process(&term.bytes[screen.parsed..]);
    assert!(!screen.parser.screen().alternate_screen());
    assert_eq!(screen.parser.screen().contents(), primary);
    assert_eq!(screen.parser.screen().cursor_position(), cursor);

    // vt100 ignores kitty text sizing. Check raw bytes as well so an
    // unsupported probe that would overwrite real shell text cannot hide.
    for probe in [b"\x1b]66;".as_slice(), b"\x9d66;", b"\x1b[>q", b"\x1b[>0q"] {
        assert!(
            !term.bytes.windows(probe.len()).any(|bytes| bytes == probe),
            "{probe:?}"
        );
    }
    let outside = Pty::primary(&term.bytes);
    for hidden in [prompt, "● ready", "RECENT_REPLY", "private_title"] {
        assert!(!outside.contains(hidden), "{outside:?}");
    }
}

#[test]
fn shell_rows_survive_full_startup_and_exit_on_a_text_sizing_terminal() {
    check_shell_rows(&[], 30, 100, "Ask opencode-rs", "opencode");
}

#[test]
fn shell_rows_survive_mini_startup_and_exit_on_a_text_sizing_terminal() {
    check_shell_rows(&["mini"], 16, 60, "Ask or type /", "opencode mini");
}

#[test]
fn late_width_reports_never_swallow_draft_text_paste_navigation_or_quit() {
    for args in [&[][..], &["mini"][..]] {
        let root = tempfile::tempdir().unwrap();
        let (mut command, _) = Pty::session_fixture(
            root.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        command
            .env("TERM", "xterm-kitty")
            .env("TERM_PROGRAM", "kitty");
        let mut term = Pty::attach_with_size(command, false, geometry(30, 100));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(30.try_into().unwrap(), 100.try_into().unwrap(), 0),
            parsed: 0,
        };
        let prompt = if args.is_empty() {
            "Ask opencode-rs"
        } else {
            "Ask or type /"
        };
        term.wait_for_draft_frame(prompt);
        // Ratatui queues Show followed by MoveTo. Consume the CUP as
        // well, even if the PTY separated them into different reads.
        term.wait("H");
        screen.wait(&mut term, &[prompt, "● ready"]);
        let start = screen.parser.screen().cursor_position();

        // Simulate a late response to an earlier program. The UI doesn't
        // issue a query. Even a split reply must terminate before the
        // next UTF-8 input, paste, or keyboard command.
        term.send(b"\x1b[?2027;");
        term.pump();
        term.send(b"0$y");
        term.send("👍🏽".as_bytes());
        term.wait_for_draft_frame("🏽");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        let end = screen.parser.screen().cursor_position();
        assert_eq!(end, (start.0, start.1 + 2));
        term.send(b"\x1b[?2031;2$y\x1b[200~WIDE_LIMIT\x1b[201~");
        screen.wait(&mut term, &["WIDE_LIMIT"]);
        term.send(b"\x1b[D!");
        screen.check(&mut term, &["WIDE_LIMI!T"], &["2027;", "2031;"]);
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("WIDE_"));
    }
}

#[test]
fn wide_emoji_uses_separate_terminal_cells_and_keeps_a_single_editable_grapheme() {
    for args in [&["--wide-emoji"][..], &["mini", "--wide-emoji"][..]] {
        let root = tempfile::tempdir().unwrap();
        let (command, _) = Pty::session_fixture(
            root.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        let mut term = Pty::attach_with_size(command, false, geometry(30, 100));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(30.try_into().unwrap(), 100.try_into().unwrap(), 0),
            parsed: 0,
        };
        let prompt = if args[0] == "mini" {
            "Ask or type /"
        } else {
            "Ask opencode-rs"
        };
        term.wait_for_draft_frame(prompt);
        term.wait("H");
        screen.wait(&mut term, &[prompt, "● ready"]);
        let start = screen.parser.screen().cursor_position();
        term.send(b"\x1b[?2027;0$y");
        term.send("👍🏽".as_bytes());
        term.wait_for_draft_frame("🏽");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        assert_eq!(
            screen.parser.screen().cursor_position(),
            (start.0, start.1 + 4)
        );
        term.send(b"\x1b[D\x1b[200~LEFT\x1b[201~");
        screen.wait(&mut term, &["LEFT👍🏽"]);
        term.send(b"\x1b[C\x7f!");
        screen.check(&mut term, &["LEFT!"], &["🏽", "👍", "2027;"]);
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("LEFT!"));
    }
}

#[test]
fn removing_a_clustered_emoji_clears_split_cells_on_older_terminals() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let (command, _) = Pty::session_fixture(
            root.path(),
            "http://127.0.0.1:1",
            &[mode],
            None,
            None,
            None,
            None,
        );
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["● ready"]);
        term.send(b"\x1b[200~NOTE\x1b[201~");
        term.wait_for_draft_frame("NOTE");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        let start = screen.parser.screen().cursor_position();
        term.send("👍🏽".as_bytes());
        term.wait_for_draft_frame("🏽");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        // A legacy emulator draws both glyphs even if the normal cursor
        // was measured as a single grapheme. It must still erase both.
        assert_eq!(
            screen.parser.screen().cursor_position(),
            (start.0, start.1 + 2)
        );
        assert!(screen.parser.screen().contents().contains("👍🏽"));
        term.send(b"\x7f!");
        term.wait_for_draft_frame("!");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        let after = screen.parser.screen().contents();
        assert!(
            after.contains("NOTE!") && !after.contains('👍') && !after.contains('🏽'),
            "{mode}: {after}"
        );
        assert_eq!(
            screen.parser.screen().cursor_position(),
            (start.0, start.1 + 1)
        );
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("NOTE"));
    }
}

#[test]
fn live_emoji_width_correction_remeasures_the_same_draft_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let (command, _) = Pty::session_fixture(
            root.path(),
            "http://127.0.0.1:1",
            &[mode],
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["● ready"]);
        fn caret(term: &mut Pty, screen: &mut WorkbenchScreen, symbol: &str) -> (u16, u16) {
            term.wait_for_draft_frame(symbol);
            term.wait("H");
            screen.parser.process(&term.bytes[screen.parsed..term.mark]);
            screen.parsed = term.mark;
            screen.parser.screen().cursor_position()
        }
        term.send(b"\x1b[200~UNSENT\x1b[201~");
        let base = caret(&mut term, &mut screen, "UNSENT");
        term.send("👍🏽".as_bytes());
        assert_eq!(caret(&mut term, &mut screen, "🏽"), (base.0, base.1 + 2));

        term.send(b"\x1bOR/emoji width");
        screen.wait(
            &mut term,
            &["Prompt emoji width", "Clustered", "Find › emoji width"],
        );
        term.send(b"\x1b[C");
        screen.wait(
            &mut term,
            &[
                "Prompt emoji width",
                "Default · Clustered",
                "Wide",
                "Emoji components",
            ],
        );
        let read = || {
            serde_json::from_slice::<serde_json::Value>(
                &fs::read(paths.data_dir.join("tui-view.json")).unwrap(),
            )
            .unwrap()
        };
        assert_eq!(read()["wide_emoji"], true);
        term.send(b"\x1bOR");
        screen.check(&mut term, &["UNSENT", "● ready"], &["Find › emoji width"]);
        term.send("λ".as_bytes());
        assert_eq!(caret(&mut term, &mut screen, "λ"), (base.0, base.1 + 5));

        term.send(b"\x1bOR/emoji width");
        screen.wait(
            &mut term,
            &[
                "Prompt emoji width",
                "Default · Clustered",
                "Find › emoji width",
            ],
        );
        term.send(b"\x1b[D");
        screen.check(
            &mut term,
            &["Prompt emoji width", "Clustered", "Try Wide"],
            &["Emoji components"],
        );
        assert!(read().get("wide_emoji").is_none());
        term.send(b"\x1bOR");
        screen.check(&mut term, &["UNSENT", "● ready"], &["Find › emoji width"]);
        term.send("β".as_bytes());
        assert_eq!(caret(&mut term, &mut screen, "β"), (base.0, base.1 + 4));
        term.send(b"\x7f\x7f\x7f!");
        screen.check(&mut term, &["UNSENT!"], &["👍", "🏽", "λ", "β"]);
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("UNSENT"));
    }
}

#[test]
fn measured_emoji_width_uses_only_fresh_matching_cursor_reports_and_never_saves_an_override() {
    for (mode, reply, saved, cells) in [
        ("tui", Some("\x1b[3;10R"), false, 4),
        ("mini", Some("\x1b[3;8R"), true, 2),
        ("mini", Some("\x1b[4;8R"), true, 4),
        ("tui", Some("\x1b[3;9R"), false, 2),
        ("tui", None, true, 4),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (cmd, _) = Pty::session_fixture(
            root.path(),
            "http://127.0.0.1:1",
            &[mode, "--detect-emoji-width"],
            None,
            None,
            None,
            None,
        );
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        let prefs = paths.data_dir.join("tui-view.json");
        fs::create_dir_all(&paths.data_dir).unwrap();
        let initial = format!(r#"{{"wide_emoji":{saved}}}"#);
        fs::write(&prefs, &initial).unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait("👍🏽");
        term.wait("\x1b[6n");
        // A private-mode reply is not an answer to our cursor query.
        term.send(b"\x1b[?2027;0$y");
        if let Some(reply) = reply {
            term.send(reply.as_bytes());
        }
        let mut screen = WorkbenchScreen::new();
        screen.check(&mut term, &["● ready"], &["👍", "🏽", "2027;"]);
        term.send(b"\x1b[200~IN_DRAFT\x1b[201~");
        term.wait_for_draft_frame("IN_DRAFT");
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        let start = screen.parser.screen().cursor_position();
        term.send("👍🏽".as_bytes());
        term.wait_for_draft_frame(if cells == 4 { "🏽" } else { "👍" });
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        assert_eq!(
            screen.parser.screen().cursor_position(),
            (start.0, start.1 + cells),
            "{mode} {reply:?}"
        );
        term.send(b"\x7f!");
        screen.check(&mut term, &["IN_DRAFT!"], &["👍", "🏽"]);
        term.shutdown_after_width_measurement();
        let bytes = String::from_utf8_lossy(&term.bytes);
        assert_eq!(bytes.matches("\x1b[6n").count(), 1);
        assert_eq!(bytes.matches(LEAVE).count(), 1);
        assert!(!Pty::primary(&term.bytes).contains("👍"));
        assert_eq!(fs::read_to_string(prefs).unwrap(), initial);
    }
}

#[test]
fn measuring_an_existing_emoji_draft_reflows_in_place_without_persisting_an_inferred_setting() {
    fn caret(term: &mut Pty, screen: &mut WorkbenchScreen, symbol: &str) -> (u16, u16) {
        term.wait_for_draft_frame(symbol);
        term.wait("H");
        screen.parser.process(&term.bytes[screen.parsed..term.mark]);
        screen.parsed = term.mark;
        screen.parser.screen().cursor_position()
    }
    for mode in ["tui", "mini"] {
        for (saved, reply, wide) in [
            (false, "\x1b[3;10R", true),
            (true, "\x1b[3;8R", false),
            (true, "\x1b[4;8R", true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let (cmd, _) =
                Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
            let paths =
                ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
            let prefs = paths.data_dir.join("tui-view.json");
            let initial = format!(r#"{{"wide_emoji":{saved}}}"#);
            fs::write(&prefs, &initial).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["● ready"]);
            term.send(b"\x1b[200~KEPT\x1b[201~");
            let start = caret(&mut term, &mut screen, "KEPT");
            term.send("👍🏽".as_bytes());
            assert_eq!(
                caret(&mut term, &mut screen, "🏽"),
                (start.0, start.1 + if saved { 4 } else { 2 })
            );
            term.send(b"\x1bOR/emoji width");
            screen.wait(
                &mut term,
                &[
                    "Find › emoji width",
                    "Prompt emoji width",
                    "Ctrl+G measures",
                ],
            );
            term.send(b"\x07");
            term.wait("\x1b[6n");
            // Pending ordinary keys must survive a delayed terminal reply.
            term.send(b"\x1b[?2027;0$y");
            std::thread::sleep(Duration::from_millis(30));
            term.send(reply.as_bytes());
            term.wait("Ctrl+G measures");
            screen.check(
                &mut term,
                &[
                    "Prompt emoji width",
                    if wide { "Emoji components" } else { "Try Wide" },
                ],
                &["2027;"],
            );
            term.send(b"\x1bOR");
            screen.check(&mut term, &["KEPT", "● ready"], &["Find › emoji width"]);
            term.send("λ".as_bytes());
            let end = caret(&mut term, &mut screen, "λ");
            assert_eq!(
                end.1,
                start.1 + if wide { 5 } else { 3 },
                "{mode} {reply:?}"
            );
            term.send(b"\x7f\x7f!");
            screen.check(&mut term, &["KEPT!"], &["👍", "🏽"]);
            term.shutdown_after_width_measurement();
            let all = String::from_utf8_lossy(&term.bytes);
            assert_eq!(all.matches("\x1b[6n").count(), 1);
            assert_eq!(fs::read_to_string(prefs).unwrap(), initial);
        }
    }
}

#[test]
fn emoji_measurement_keeps_ordinary_keys_received_while_waiting_and_ignores_typeahead() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let (cmd, _) = Pty::session_fixture(
            dir.path(),
            "http://127.0.0.1:1",
            &[mode],
            None,
            None,
            None,
            None,
        );
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["● ready"]);
        term.send(b"EDITABLE\x1bOR/emoji width");
        screen.wait(
            &mut term,
            &[
                "Find › emoji width",
                "Prompt emoji width",
                "Ctrl+G measures",
            ],
        );
        term.send(b"\x07\x1bOR");
        screen.check(&mut term, &["EDITABLE", "● ready"], &["Find › emoji width"]);
        assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b[6n"));
        term.send(b"\x1bOR/emoji width");
        screen.wait(
            &mut term,
            &[
                "Find › emoji width",
                "Prompt emoji width",
                "Ctrl+G measures",
            ],
        );
        term.send(b"\x07");
        term.wait("\x1b[6n");
        // A real key arrived after the query, before the terminal report.
        // Its action is still owned by Settings and it must run once.
        term.send(b"\x1bOR");
        std::thread::sleep(Duration::from_millis(30));
        term.send(b"\x1b[3;10R");
        screen.check(&mut term, &["EDITABLE", "● ready"], &["Find › emoji width"]);
        term.send(b"!");
        screen.check(&mut term, &["EDITABLE!"], &["Find › emoji width"]);
        term.shutdown_after_width_measurement();
        assert_eq!(
            String::from_utf8_lossy(&term.bytes)
                .matches("\x1b[6n")
                .count(),
            1
        );
    }
}
