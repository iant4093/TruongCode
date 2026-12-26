use super::*;

fn launch(root: &Path, mode: &str, keys: Option<&str>) -> (Pty, SqliteRepository) {
    let cmd = Pty::fixture_command(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
    let paths =
        ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
    if let Some(keys) = keys {
        fs::write(paths.data_dir.join("tui-keys.json"), keys).unwrap();
    }
    let db = SqliteRepository::open(database_path(&paths)).unwrap();
    (Pty::attach(cmd, false), db)
}

#[test]
fn split_input_paste_waits_for_both_markers_and_commits_one_private_edit() {
    for mode in ["tui", "mini"] {
        for open in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (mut term, db) = launch(root.path(), mode, None);
            let before = db.list_sessions().unwrap();
            let messages = db.load_messages(before[0].id).unwrap();
            let mut first = WorkbenchScreen::new();
            first.wait(&mut term, &["RECENT_REPLY"]);
            let typed = if mode == "mini" { "› hi" } else { "│hi " };
            if open {
                term.send(b"hi ");
                first.wait(&mut term, &[typed]);
                term.send(b"\x1b[20");
            } else {
                term.send(b"\x1b[200~/new\r/exit SPLIT_CLOSE\x1b[201");
            }
            // Ask for a fresh frame while the first chunk is incomplete.
            // This demonstrates the event loop is live even if the PTY
            // or the process launches slowly under system pressure.
            let start = Instant::now();
            let mut partial = WorkbenchScreen {
                parser: vt100::Parser::new(31.try_into().unwrap(), 100.try_into().unwrap(), 0),
                parsed: term.bytes.len(),
            };
            term.resize(31, 100);
            let unchanged = if open { typed } else { "RECENT_REPLY" };
            partial.check(
                &mut term,
                &[unchanged, "RECENT_REPLY"],
                &["SPLIT_CLOSE", "[20", "0~one", "hi one"],
            );
            // Match the upstream split-marker delay as a *minimum* only.
            // All correctness checks wait on content rather than timing.
            while start.elapsed() < Duration::from_millis(300) {
                term.pump();
            }
            if open {
                term.send(b"0~one\rtwo\x1b[201~");
            } else {
                term.send(b"~");
            }
            let (head, tail) = if open {
                ("hi one", "two")
            } else {
                ("/new", "/exit SPLIT_CLOSE")
            };
            let (first_row, second_row) = if mode == "mini" {
                (format!("› {head}"), format!("  {tail}"))
            } else {
                (format!("│{head:<98}│"), format!("│{tail:<98}│"))
            };
            partial.check(
                &mut term,
                &[&first_row, &second_row],
                &["[20", "0~one", "SPLIT_CLOSE~"],
            );
            let body = partial.parser.screen().contents();
            // VT screens can retain background fill through column 100.
            // Preserve the exact leading prompt, indentation and borders.
            let rows = body
                .lines()
                .map(|row| row.trim_end_matches(' '))
                .collect::<Vec<_>>();
            assert_eq!(
                rows.iter().filter(|row| **row == first_row).count(),
                1,
                "{body}"
            );
            assert_eq!(
                rows.iter().filter(|row| **row == second_row).count(),
                1,
                "{body}"
            );
            assert!(
                rows.windows(2)
                    .any(|pair| pair == [first_row.as_str(), second_row.as_str()]),
                "{body}"
            );
            term.send(b"\x1b-");
            partial.check(&mut term, &["RECENT_REPLY", unchanged], &[head, tail]);
            term.shutdown();
            let primary = Pty::primary(&term.bytes);
            assert!(!primary.contains(head) && !primary.contains(tail));
            assert_eq!(db.list_sessions().unwrap(), before);
            assert_eq!(db.load_messages(before[0].id).unwrap(), messages);
        }
    }
}

#[test]
fn split_input_shift_f3_uses_kitty_form_and_ignores_cursor_position_replies() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let (mut term, db) = launch(
            root.path(),
            mode,
            Some(r#"{"opencode.settings":"shift+f3"}"#),
        );
        let before = db.list_sessions().unwrap();
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        // Crossterm interprets CSI row ; column R as a position report.
        // Include the ambiguous legacy sequence, a row-two probe, and
        // unmodified F3 to check that the trusted remap took effect.
        term.send(b"KEEP\x1b[1;2R_THIS\x1b[2;40R_PRIVATE\x1bOR_DRAFT");
        let draft = "KEEP_THIS_PRIVATE_DRAFT";
        screen.check(
            &mut term,
            &[draft],
            &["Transcript display", "1;2R", "2;40R"],
        );
        term.send(b"\x1b[13;2~");
        screen.wait(&mut term, &["Transcript display", "Mouse capture"]);
        term.send(b"\x1b");
        screen.check(&mut term, &[draft], &["Transcript display"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains(draft) && !primary.contains("Transcript display"));
        assert_eq!(db.list_sessions().unwrap(), before);
    }
}
