use super::*;

#[test]
fn fresh_home_reopens_the_newest_saved_chat_and_restores_only_the_generic_window_title() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let (cmd, old) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let first = db.get_session(old).unwrap().unwrap();
        let next = db
            .create_session(
                &NewSession::new(&first.workspace_path, "fixture").with_title("Write docs"),
            )
            .unwrap();
        db.append_message(&Message::text(
            next.id,
            Role::User,
            "please review",
            first.updated_at + 1,
        ))
        .unwrap();
        db.append_message(&Message::text(
            next.id,
            Role::Assistant,
            "The parser drops the last token.",
            first.updated_at + 2,
        ))
        .unwrap();
        let before = db.load_messages(next.id).unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"terminal_title":true}"#,
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait(ENTER);
        term.send(b"early");
        let mut screen = WorkbenchScreen::new();
        term.wait("\x1b]2;TruongCode\x07");
        screen.check(
            &mut term,
            &["early", "fixture"],
            &["RECENT_REPLY", "The parser drops"],
        );
        term.send(b"\x7f\x7f\x7f\x7f\x7f");
        screen.check(&mut term, &["fixture"], &["early"]);
        term.send(if mode == "mini" { b"\x12" } else { b"\x0c" });
        screen.wait(
            &mut term,
            &["sessions · newest first", "Write docs", "private_title"],
        );
        let list = screen.parser.screen().contents();
        assert!(
            list.find("Write docs").unwrap() < list.find("private_title").unwrap(),
            "{list}"
        );
        term.send(b"Write docs");
        screen.check(&mut term, &["Write docs"], &["private_title"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["The parser drops the last token."],
            &["sessions · newest first", "RECENT_REPLY"],
        );
        term.shutdown();
        let all = String::from_utf8_lossy(&term.bytes);
        assert_eq!(all.matches("\x1b[22;2t").count(), 1);
        assert_eq!(all.matches("\x1b]2;TruongCode\x07").count(), 1);
        assert_eq!(all.matches("\x1b]2;\x07\x1b[23;2t").count(), 1);
        let outside = Pty::primary(&term.bytes);
        for token in ["private_title", "Write docs", "The parser drops", "early"] {
            assert!(!outside.contains(token));
        }
        assert_eq!(db.load_messages(next.id).unwrap(), before);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_session_shows_a_real_text_delta_before_the_rest_of_the_response_is_released() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("continued.jsonl");
        let turn = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
            .lines()
            .nth(3)
            .unwrap()
            .replace("All done: ", "Moving the bound. ")
            .replace("greeting.txt was read, edited, ", "Fixed the parser. ")
            .replace("and the bash check printed e2e-bash-ok.", "No tokens lost.");
        fs::write(&path, format!("{turn}\n")).unwrap();
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (send, held) = tokio::sync::oneshot::channel();
        let server =
            MockCassetteServer::start_with_frame_gates(path, vec![Some((3, (arrived, held)))])
                .await;
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let mut term = Pty::launch_mode(root, server.base_url(), &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", "fixture"]);
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let existing = db.list_sessions().unwrap();
        assert_eq!(existing.len(), 1);
        term.send(b"Fix it\r");
        // Drain the PTY while the server holds the last two text deltas.
        screen.check(
            &mut term,
            &["Fix it", "Moving the bound."],
            &["Fixed the parser.", "No tokens lost."],
        );
        tokio::time::timeout(Duration::from_secs(12), ready)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(server.request_count(), 1);
        let payload = &server.recorded_requests()[0].body;
        for token in [
            "private_question",
            "private_followup",
            "RECENT_REPLY",
            "Fix it",
        ] {
            assert_eq!(payload.matches(token).count(), 1);
        }
        send.send(()).unwrap();
        screen.wait(
            &mut term,
            &[
                "Moving the bound. Fixed the parser. No tokens lost.",
                "ready",
            ],
        );
        term.shutdown();
        let after = db.list_sessions().unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].id, existing[0].id);
        assert_eq!(db.load_messages(existing[0].id).unwrap().len(), 6);
        let outside = Pty::primary(&term.bytes);
        for token in [
            "RECENT_REPLY",
            "Fix it",
            "Moving the bound",
            "No tokens lost",
        ] {
            assert!(!outside.contains(token));
        }
        server.shutdown().await;
    }
}

#[test]
fn opted_in_window_title_clips_the_original_chat_and_restores_the_callers_title() {
    for mode in ["tui", "mini"] {
        for name in [
            "Parser navigation",
            "Review the longest 東京 session title with another ten words",
            "private_question",
            "Needs\nattention",
            "bad title\u{1b}]2;replacement\u{7}",
            "safe name \u{202e}text",
        ] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let paths =
                ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
            let (mut cmd, id) = Pty::session_fixture(
                dir,
                "http://127.0.0.1:1",
                &[mode, "--show-chat-title"],
                None,
                None,
                None,
                None,
            );
            cmd.args(["-s", &id.to_string()]);
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            db.update_session_title(id, name).unwrap();
            let before = db.load_messages(id).unwrap();
            let settings = r#"{"terminal_title":true}"#;
            fs::write(paths.data_dir.join("tui-view.json"), settings).unwrap();
            let expected = match name {
                "Parser navigation" => "TruongCode - Parser navigation".to_owned(),
                s if s.starts_with("Review") => {
                    format!("TruongCode - {}...", s.chars().take(37).collect::<String>())
                }
                _ => "TruongCode".to_owned(),
            };
            let mut term = Pty::attach(cmd, false);
            term.wait(ENTER);
            term.wait(&format!("\x1b]2;{expected}\x07"));
            term.wait("RECENT_REPLY");
            term.shutdown();
            let output = String::from_utf8_lossy(&term.bytes);
            assert_eq!(output.matches("\x1b[22;2t").count(), 1);
            assert_eq!(output.matches("\x1b]2;\x07\x1b[23;2t").count(), 1);
            for label in output.split("\x1b]2;").skip(1) {
                let label = label.split_once('\u{7}').unwrap().0;
                assert!(
                    label.is_empty() || label == "TruongCode" || label == expected,
                    "{label:?}"
                );
            }
            assert_eq!(db.load_messages(id).unwrap(), before);
            assert_eq!(
                fs::read_to_string(paths.data_dir.join("tui-view.json")).unwrap(),
                settings
            );
        }
    }
}

#[test]
fn named_windows_obey_disabled_titles_and_never_follow_a_session_switch() {
    for mode in ["tui", "mini"] {
        for enabled in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let paths =
                ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
            let (mut cmd, id) = Pty::session_fixture(
                dir,
                "http://127.0.0.1:1",
                &[mode, "--show-chat-title"],
                None,
                None,
                None,
                None,
            );
            cmd.args(["-s", &id.to_string()]);
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            db.update_session_title(id, "Parsing imports").unwrap();
            let first = db.get_session(id).unwrap().unwrap();
            let other = db
                .create_session(
                    &NewSession::new(&first.workspace_path, "fixture").with_title("Line wrapping"),
                )
                .unwrap();
            for (role, body, time) in [
                (Role::User, "Review text", 1),
                (Role::Assistant, "Wrap the lines first.", 2),
            ] {
                db.append_message(&Message::text(
                    other.id,
                    role,
                    body,
                    first.updated_at + time,
                ))
                .unwrap();
            }
            let settings = format!(r#"{{"terminal_title":{enabled}}}"#);
            fs::write(paths.data_dir.join("tui-view.json"), &settings).unwrap();
            let mut term = Pty::attach(cmd, false);
            term.wait(ENTER);
            let mut screen = WorkbenchScreen::new();
            let initial = "\x1b]2;TruongCode - Parsing imports\x07";
            if enabled {
                term.wait(initial);
            }
            // Parsing a workbench frame advances the raw PTY mark too.
            screen.wait(&mut term, &["RECENT_REPLY"]);
            let start = term.bytes.len();
            for (selection, reply, absent) in [
                ("Line wrapping", "Wrap the lines first.", "RECENT_REPLY"),
                ("Parsing imports", "RECENT_REPLY", "Wrap the lines first."),
            ] {
                term.send(if mode == "mini" { b"\x12" } else { b"\x0c" });
                screen.wait(&mut term, &["sessions · newest first", selection]);
                term.send(selection.as_bytes());
                // The previous title remains in the workbench header. Check
                // membership in the filtered picker by its row detail.
                let prior = if selection == "Line wrapping" {
                    "Parsing imports"
                } else {
                    "Line wrapping"
                };
                screen.check(
                    &mut term,
                    &["sessions · 1 of 2 match", &format!("{selection} · fixture")],
                    &[&format!("{prior} · fixture")],
                );
                term.send(b"\r");
                screen.check(&mut term, &[reply], &["sessions · newest first", absent]);
            }
            term.shutdown();
            let output = String::from_utf8_lossy(&term.bytes);
            assert!(!output.contains("\x1b]2;TruongCode - Line wrapping"));
            if enabled {
                assert!(output.contains("\x1b]2;TruongCode\x07"));
                assert!(!String::from_utf8_lossy(&term.bytes[start..]).contains(initial));
                assert_eq!(output.matches("\x1b[23;2t").count(), 1);
            } else {
                assert!(!output.contains("\x1b]2;"));
                assert!(!output.contains("\x1b[22;2t"));
            }
            assert_eq!(
                fs::read_to_string(paths.data_dir.join("tui-view.json")).unwrap(),
                settings
            );
        }
    }
}

#[test]
fn named_window_revalidates_on_each_return_from_job_control() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut cmd, id) = Pty::session_fixture(
            dir,
            "http://127.0.0.1:1",
            &[mode, "--show-chat-title"],
            None,
            None,
            None,
            None,
        );
        cmd.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        db.update_session_title(id, "Parsing imports").unwrap();
        let before = db.load_messages(id).unwrap();
        fs::write(
            paths.data_dir.join("tui-view.json"),
            r#"{"terminal_title":true}"#,
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        let title = "\x1b]2;TruongCode - Parsing imports\x07";
        term.wait(title);
        term.wait("RECENT_REPLY");
        for _ in 0..2 {
            // This PTY has no controlling process group. The suspension
            // request returns immediately after lending the terminal.
            term.send(b"\x1a");
            term.wait(LEAVE);
            term.wait(ENTER);
            term.wait(title);
            term.wait("RECENT_REPLY");
        }
        term.shutdown();
        let output = String::from_utf8_lossy(&term.bytes);
        assert_eq!(output.matches(title).count(), 3);
        assert_eq!(output.matches("\x1b[22;2t").count(), 3);
        assert_eq!(output.matches("\x1b]2;\x07\x1b[23;2t").count(), 3);
        assert_eq!(db.load_messages(id).unwrap(), before);
    }
}
