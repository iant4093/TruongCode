//! Exercise the actual host dispatch, including the reserved interrupt.
use super::*;

fn location(screen: &WorkbenchScreen) -> String {
    screen
        .parser
        .screen()
        .contents()
        .lines()
        .find(|row| row.contains("0 reviewed"))
        .and_then(|row| {
            row.split(" · ").find(|part| {
                part.split_once('/').is_some_and(|(at, total)| {
                    at.parse::<usize>().is_ok() && total.parse::<usize>().is_ok()
                })
            })
        })
        .map(str::to_owned)
        .expect("review row and position")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remaining_picker_distinguishes_two_writes_to_one_file_on_private_screens() {
    for mode in ["mini", "tui"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cassette = root.join("writes.jsonl");
        let write = |content| {
            approval_cassette(
                "write",
                serde_json::json!({"path":"pin.rs","content":content}),
            )
        };
        let first = write("first\n");
        let second = write("second\n")
            .replace("toolu_fixture", "toolu_again")
            .replace("msg_fixture_request", "msg_again");
        fs::write(
            &cassette,
            format!("{}\n{second}", first.lines().next().unwrap()),
        )
        .unwrap();
        let server = MockCassetteServer::start(&cassette).await;
        let cmd = Pty::fixture_command(root, server.base_url(), &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::create_dir_all(paths.global_config.parent().unwrap()).unwrap();
        fs::write(&paths.global_config, "[permissions]\nedit = 'allow'\n").unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", "ready"]);
        term.send(b"Update twice\r");
        screen.wait(&mut term, &["All done", "ready"]);
        term.send(b"/diff session\r");
        screen.wait(&mut term, &["1/2 [ ] write  pin.rs", "0 reviewed"]);
        term.send(b"m");
        screen.wait(&mut term, &["1/2 [x] write  pin.rs", "1 reviewed"]);
        term.send(b"/");
        screen.wait(&mut term, &["Find file · 2/2", "Ctrl+R Show remaining"]);
        term.send(b"PIN rs");
        screen.wait(&mut term, &["/ PIN rs", "1 [x] pin.rs", "2 [ ] pin.rs"]);
        term.send(b"\x12");
        screen.check(
            &mut term,
            &[
                "Remaining · 1/1",
                "› 2 [ ] pin.rs",
                "1/2 reviewed",
                "Ctrl+R Show all",
            ],
            &["1 [x] pin.rs"],
        );
        term.resize(12, 36);
        screen
            .parser
            .set_size(12.try_into().unwrap(), 36.try_into().unwrap());
        screen.wait(
            &mut term,
            &["Remaining · 1/1", "› 2 [ ] pin.rs", "/ PIN rs", "Esc Back"],
        );
        term.send(b"\r");
        screen.wait(&mut term, &["2/2 [ ] write  pin.rs"]);
        term.send(b"m");
        screen.wait(&mut term, &["2/2 [x] write  pin.rs"]);
        term.send(b"/");
        screen.wait(&mut term, &["Find file · 2/2", "2/2 reviewed"]);
        term.send(b"\x12");
        screen.wait(&mut term, &["All files reviewed", "Ctrl+R Show all"]);
        term.send(b"\r\x12");
        screen.wait(
            &mut term,
            &["Find file · 2/2", "1 [x] pin.rs", "2 [x] pin.rs"],
        );
        term.send(b"\x1b");
        screen.wait(&mut term, &["2/2 [x] write  pin.rs"]);
        term.send(b"q");
        screen.check(&mut term, &[], &["2/2 [x] write  pin.rs"]);
        term.shutdown();
        assert_eq!(server.request_count(), 3);
        assert_eq!(
            fs::read_to_string(root.join("project/pin.rs")).unwrap(),
            "second\n"
        );
        assert!(!Pty::primary(&term.bytes).contains("Ctrl+R Show remaining"));
        server.shutdown().await;
    }
}

#[test]
fn physical_diff_hunk_wheel_mark_and_interrupt_return_to_the_same_prompt() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let url = "http://127.0.0.1:1";
        let mut term = if mini {
            Pty::launch(root.path(), url, &["--no-replay"])
        } else {
            Pty::launch_mode(root.path(), url, &["tui"], None, None)
        };
        let ready = if mini {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        };
        term.wait(ready);
        let target = root.path().join("project/greeting.txt");
        let source = (0..64)
            .map(|i| format!("number {i:02}\n"))
            .collect::<String>();
        fs::write(&target, &source).unwrap();
        review_repository(root.path());
        let updated = source
            .replace("number 03", "FIRST_PRIVATE_ROW")
            .replace("number 43", "SECOND_PRIVATE_ROW");
        fs::write(&target, &updated).unwrap();
        term.send(b"/diff worktree\r");
        let mut screen = WorkbenchScreen::new();
        let title = "Git worktree changes";
        screen.wait(
            &mut term,
            &[
                title,
                "FIRST_PRIVATE_ROW",
                "SECOND_PRIVATE_ROW",
                "0 reviewed",
                "[ ] greeting.txt",
                "Hunk",
            ],
        );
        let first = location(&screen);
        assert!(first.starts_with("1/"), "{first}");
        term.send(b"]");
        screen.check(
            &mut term,
            &["0 reviewed", "SECOND_PRIVATE_ROW"],
            &[&format!(" · {first} · ")],
        );
        let second = location(&screen);
        assert_ne!(first, second);
        term.send(b"\x1b[<65;75;10M");
        screen.check(
            &mut term,
            &["0 reviewed", title],
            &[&format!(" · {second} · ")],
        );
        assert_ne!(second, location(&screen));
        // First visible file in the tree, not the diff body.
        term.send(b"\x1b[<2;4;5M\x1b[<2;4;5m");
        screen.wait(&mut term, &["Mark reviewed", "Enter Apply", "greeting.txt"]);
        term.send(b"\r");
        screen.wait(&mut term, &["1 reviewed", "[x] greeting.txt"]);
        term.send(b"\x03");
        term.wait(ready);
        assert!(term.child.try_wait().unwrap().is_none());
        term.send(b"/diff turn\r");
        term.wait("Last turn changes");
        term.wait("No edits this turn");
        term.send(b"q");
        term.wait(ready);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for hidden in [
            title,
            "greeting.txt",
            "FIRST_PRIVATE_ROW",
            "SECOND_PRIVATE_ROW",
            "Last turn changes",
        ] {
            assert!(!public.contains(hidden), "{hidden}");
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), updated);
    }
}

#[test]
fn private_diff_routes_open_docked_or_full_and_keep_marks_through_navigation_and_resize() {
    for mode in ["mini", "tui"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cmd = Pty::fixture_command(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let source = (0..64)
            .map(|i| format!("line {i:02}\n"))
            .collect::<String>();
        let target = root.join("project/greeting.txt");
        fs::write(&target, &source).unwrap();
        let project = review_repository(root);
        let updated = source
            .replace("line 04", "FIRST_EDIT")
            .replace("line 44", "SECOND_EDIT");
        fs::write(&target, &updated).unwrap();
        fs::write(project.join("util.rs"), "pub mod extra;\n").unwrap();
        let prefs = ConfigPaths::from_roots(root.join("config"), root.join("data"), project)
            .data_dir
            .join("tui-view.json");
        fs::write(
            &prefs,
            r#"{"diff_layout":"auto","diff_source":"uncommitted","diff_continuous":true}"#,
        )
        .unwrap();
        let mut term = Pty::attach_with_size(cmd, false, geometry(40, 140));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(40.try_into().unwrap(), 140.try_into().unwrap(), 0),
            parsed: 0,
        };
        let saved =
            || serde_json::from_slice::<serde_json::Value>(&fs::read(&prefs).unwrap()).unwrap();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/settings diff chat pane\r");
        screen.wait(&mut term, &["› Diff chat pane", "Default · Off"]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["› Diff chat pane", "On", "Show recent chat"]);
        assert_eq!(saved()["diff_chat"], true);
        term.send(b"\x1bOR");
        screen.check(&mut term, &["RECENT_REPLY"], &["Diff chat pane"]);
        term.send(b"/diff\r");
        let title = "Git worktree changes";
        screen.wait(
            &mut term,
            &[
                title,
                "Recent chat",
                "private_question",
                "Unified",
                "All files · 1/2",
                "FIRST_EDIT",
                "0 reviewed",
            ],
        );
        let first = location(&screen);
        term.send(b"]");
        screen.check(
            &mut term,
            &["SECOND_EDIT", "0 reviewed"],
            &[&format!(" · {first} · ")],
        );
        let second = location(&screen);
        assert_ne!(first, second);
        term.send(b"n");
        screen.wait(&mut term, &["2/2 [ ] Git  util.rs", "pub mod extra;"]);
        term.send(b"m");
        screen.wait(&mut term, &["2/2 [x] Git  util.rs", "1 reviewed", "f Full"]);
        term.resize(20, 92);
        screen
            .parser
            .set_size(20.try_into().unwrap(), 92.try_into().unwrap());
        screen.check(
            &mut term,
            &["1 reviewed", "util.rs"],
            &["Recent chat", "private_question"],
        );
        term.resize(40, 140);
        screen
            .parser
            .set_size(40.try_into().unwrap(), 140.try_into().unwrap());
        screen.wait(
            &mut term,
            &["Recent chat", "1 reviewed", "2/2 [x] Git  util.rs"],
        );
        term.send(b"f");
        screen.check(
            &mut term,
            &["Split · before / after", "›[x] util.rs"],
            &["Recent chat", "private_question"],
        );
        term.send(b"v");
        screen.check(&mut term, &["Unified", "›[x] util.rs"], &["Split · before"]);
        term.send(b"s");
        screen.check(
            &mut term,
            &["2/2 [x] Git  util.rs", "1 reviewed"],
            &["All files ·", "FIRST_EDIT"],
        );
        term.send(b"b");
        screen.check(
            &mut term,
            &["pub mod extra;", "1 reviewed"],
            &["›[x] util.rs", "greeting.txt"],
        );
        term.send(b"q");
        screen.check(&mut term, &["RECENT_REPLY"], &[title]);
        assert_eq!(saved()["diff_chat"], true);
        term.send(b"/settings diff chat pane\r");
        screen.wait(&mut term, &["› Diff chat pane", "On"]);
        term.send(b"\x12");
        screen.wait(&mut term, &["Enter Reset this setting", "Default · Off"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["› Diff chat pane", "Default · Off"],
            &["Enter Reset this setting"],
        );
        assert!(saved().get("diff_chat").is_none());
        term.send(b"\x1bOR");
        screen.check(&mut term, &["RECENT_REPLY"], &["Diff chat pane"]);
        term.send(b"/diff\r");
        screen.check(
            &mut term,
            &[
                title,
                "All files · 1/2",
                "0 reviewed",
                "FIRST_EDIT",
                "f Chat",
            ],
            &["Recent chat", "private_question"],
        );
        let at = location(&screen);
        term.send(b"]");
        screen.check(
            &mut term,
            &["SECOND_EDIT", "0 reviewed"],
            &[&format!(" · {at} · ")],
        );
        let at_second = location(&screen);
        term.send(b"]");
        screen.wait(&mut term, &["2/2 [ ] Git  util.rs", "pub mod extra;"]);
        term.send(b"[");
        screen.wait(
            &mut term,
            &["1/2 [ ] Git  greeting.txt", &format!(" · {at_second} · ")],
        );
        term.send(b"s");
        screen.check(
            &mut term,
            &["1/2 [ ] Git  greeting.txt"],
            &["All files ·", "pub mod extra;"],
        );
        term.send(b"m");
        screen.wait(&mut term, &["1/2 [x] Git  greeting.txt", "1 reviewed"]);
        term.send(b"s");
        screen.wait(
            &mut term,
            &["All files · 1/2 [x] Git  greeting.txt", "1 reviewed"],
        );
        term.send(b"q");
        screen.check(&mut term, &["RECENT_REPLY"], &[title]);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [
            title,
            "FIRST_EDIT",
            "SECOND_EDIT",
            "Recent chat",
            "private_question",
            "RECENT_REPLY",
            "util.rs",
        ] {
            assert!(!public.contains(private), "{private}");
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), updated);
    }
}
