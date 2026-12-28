use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fence_heading_is_not_a_find_hit_before_or_after_a_streamed_match() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("streamed.jsonl");
        let mut answer: serde_json::Value = serde_json::from_str(
            include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
                .lines()
                .nth(3)
                .unwrap(),
        )
        .unwrap();
        let first = "```typescript\nconst x = 1\n```\n\nWe use typescript, **foo**bar.";
        let frames = answer["sse_frames"].as_array_mut().unwrap();
        for (frame, chunk) in
            frames[2..=4]
                .iter_mut()
                .zip([first, "\n\n```sh\necho typescript\n", "```"])
        {
            let data = serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":chunk}});
            *frame =
                serde_json::Value::String(format!("event: content_block_delta\ndata: {data}\n\n"));
        }
        fs::write(&path, format!("{answer}\n")).unwrap();
        let (arrived, ready) = tokio::sync::oneshot::channel();
        let (release, held) = tokio::sync::oneshot::channel();
        let server =
            MockCassetteServer::start_with_frame_gates(path, vec![Some((3, (arrived, held)))])
                .await;
        let (mut cmd, id) =
            Pty::session_fixture(root, server.base_url(), &[mode], None, None, None, None);
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"private_search_prompt\r");
        screen.wait(
            &mut term,
            &["╭─ typescript", "const x = 1", "We use typescript, foobar."],
        );
        tokio::time::timeout(Duration::from_secs(12), ready)
            .await
            .unwrap()
            .unwrap();
        term.send(b"\x06");
        screen.wait(&mut term, &["Find"]);
        term.send(b"typescript");
        screen.check(
            &mut term,
            &["1/1", "We use typescript"],
            &["1/2", "echo typescript"],
        );
        release.send(()).unwrap();
        screen.check(&mut term, &["1/2", "echo typescript"], &["1/1", "1/3"]);
        screen = WorkbenchScreen {
            parser: vt100::Parser::new(30.try_into().unwrap(), 63.try_into().unwrap(), 0),
            parsed: term.bytes.len(),
        };
        term.resize(30, 63);
        screen.wait(&mut term, &["1/2", "echo typescript"]);
        term.send(b"\x1b[B");
        screen.wait(&mut term, &["2/2", "echo typescript"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["ready", "echo typescript"], &["2/2"]);
        term.send(b"\x06");
        screen.wait(&mut term, &["Find"]);
        term.send(b"foobar");
        screen.wait(&mut term, &["1/1", "We use typescript, foobar."]);
        term.send(b"\x1b");
        screen.check(&mut term, &["ready"], &["1/1"]);
        term.shutdown();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let messages = db.load_messages(id).unwrap();
        let reply = messages.last().unwrap();
        assert_eq!(reply.role, Role::Assistant);
        let expected = format!("{first}\n\n```sh\necho typescript\n```");
        assert!(reply
            .parts
            .iter()
            .any(|part| matches!(part,opencode_core::MessagePart::Text{text} if text==&expected)));
        assert_eq!(server.request_count(), 1);
        let public = Pty::primary(&term.bytes);
        for hidden in [
            "private_search_prompt",
            "foobar",
            "typescript",
            "const x = 1",
        ] {
            assert!(!public.contains(hidden), "{hidden}");
        }
        server.shutdown().await;
    }
}

#[test]
fn navigation_overflow_cannot_accept_a_partial_find_or_timeline_filter() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/timeline followup\r");
        screen.wait(&mut term, &["Timeline", "Tab Preview"]);
        // The suffix no longer matches, but taking only the first 256
        // characters would leave the previous selection intact after trim.
        let excess = format!("\x1b[200~{}東\x1b[201~\t\r", " ".repeat(256));
        term.send(excess.as_bytes());
        screen.check(
            &mut term,
            &["Filter rejected", "Ctrl+U"],
            &["Tab Preview", "Ctrl+Y Copy"],
        );
        term.send(b"\x15question");
        screen.check(
            &mut term,
            &["1 results", "Tab Preview", "private_question"],
            &["Filter rejected"],
        );
        term.send(b"\t");
        screen.wait(
            &mut term,
            &["Timeline · Prompt", "private_question", "Ctrl+Y Copy"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &["Tab Preview"], &["Ctrl+Y Copy"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["ready", "RECENT_REPLY"], &["Tab Preview"]);
        term.send(b"overflow_draft\x06reply");
        screen.wait(&mut term, &["1/2", "Enter  jump"]);
        term.send(excess.as_bytes());
        screen.check(
            &mut term,
            &["Filter rejected", "Ctrl+U"],
            &["1/2", "Tab Preview"],
        );
        term.send(b"\x15reply");
        screen.check(&mut term, &["1/2", "Enter  jump"], &["Filter rejected"]);
        term.send(b"\x1b[B");
        screen.wait(&mut term, &["2/2", "Enter  jump"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["ready", "overflow_draft"],
            &["2/2", "Filter rejected"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert!(!term.bytes.windows(5).any(|w| w == b"\x1b]52;"));
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "overflow_draft",
            "private_question",
            "Ctrl+Y Copy",
            "Filter rejected",
        ] {
            assert!(!primary.contains(hidden), "{hidden}");
        }
    }
}

#[test]
fn find_match_keys_wrap_highlight_and_jump_without_editing_the_private_draft() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let profile = r#"{"session.find.next":"enter,f6","session.find.previous":"ctrl+g","prompt.steer.busy":"enter"}"#;
        let file = paths.data_dir.join("tui-keys.json");
        fs::write(&file, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"UNSENT_FIND\x06reply");
        screen.check(
            &mut term,
            &[
                "1/2",
                "Enter  next",
                "Tab  jump",
                "F6  next",
                "Ctrl+G  previous",
            ],
            &["F3 / Shift+F3"],
        );
        for (bytes, progress) in [
            (b"\r".as_slice(), "2/2"),
            (b"\x1b[17~".as_slice(), "1/2"),
            (b"\x07".as_slice(), "2/2"),
            (b"\x1b[13;2u".as_slice(), "1/2"),
            (b"\r".as_slice(), "2/2"),
        ] {
            term.send(bytes);
            screen.wait(&mut term, &[progress, "Tab  jump"]);
        }
        term.send(b"\t");
        screen.check(
            &mut term,
            &["UNSENT_FIND", "older_reply"],
            &["Tab  jump", "2/2"],
        );
        term.send(b"\x06reply");
        screen.wait(&mut term, &["1/2", "Enter  next"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["UNSENT_FIND"], &["Tab  jump", "1/2"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert_eq!(fs::read_to_string(file).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        assert!(
            !primary.contains("UNSENT_FIND")
                && !primary.contains("older_reply")
                && !primary.contains("Tab  jump")
        );
    }
}

#[test]
fn enhanced_find_opens_only_for_its_current_physical_binding_in_both_layouts() {
    for mode in ["tui", "mini"] {
        for binding in [None, Some("none"), Some("f4")] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (mut cmd, id) =
                Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
            cmd.env("TERM", "xterm-kitty")
                .env("TERM_PROGRAM", "kitty")
                .args(["-s", &id.to_string()]);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            if let Some(key) = binding {
                fs::write(
                    paths.data_dir.join("tui-keys.json"),
                    serde_json::json!({"session.find":key}).to_string(),
                )
                .unwrap();
            }
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let before = db.load_messages(id).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            assert!(String::from_utf8_lossy(&term.bytes).contains("\x1b[>5u"));
            term.send(b"KEEP_PRIVATE");
            screen.wait(&mut term, &["KEEP_PRIVATE"]);
            term.send(b"\x1bOP");
            screen.wait(&mut term, &["keymap & commands"]);
            term.send(b"/Super+F");
            if binding.is_none() {
                screen.wait(&mut term, &["Find help · Super+F", "Ctrl+F / Super+F"]);
            } else {
                screen.check(
                    &mut term,
                    &["Find help · Super+F", "No matches"],
                    &["Ctrl+F / Super+F"],
                );
            }
            term.send(b"\x1b[27u");
            screen.check(&mut term, &["keymap & commands"], &["Find help · Super+F"]);
            term.send(b"\x1b[27u");
            screen.check(&mut term, &["KEEP_PRIVATE"], &["keymap & commands"]);

            // Kitty CSI-u Super+F, followed by text that must reach the
            // prompt only once the original alias has been displaced.
            term.send(b"\x1b[102;9u");
            let draft = if binding.is_some() {
                term.send(b"X\x1b[102;6uY\x06Z");
                screen.check(&mut term, &["KEEP_PRIVATEXYZ"], &["Find ·", "newest first"]);
                "KEEP_PRIVATEXYZ"
            } else {
                "KEEP_PRIVATE"
            };
            if binding == Some("f4") {
                term.send(b"\x1bOS");
            }
            if binding != Some("none") {
                screen.wait(&mut term, &["Find · 4 results · newest first"]);
                term.send(b"RECENT_REPLY");
                screen.wait(&mut term, &["1/1", "RECENT_REPLY"]);
                term.send(b"\x1b[27u");
                screen.check(&mut term, &[draft], &["Find ·", "1/1"]);
            }
            term.shutdown();
            assert_eq!(db.load_messages(id).unwrap(), before);
            let primary = Pty::primary(&term.bytes);
            assert!(!primary.contains("KEEP_PRIVATE") && !primary.contains("RECENT_REPLY"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshot_shortcut_ignores_enhanced_modifiers_and_held_keys_in_both_layouts() {
    use opencode_core::SnapshotManager;
    use opencode_storage::snapshots::GitSnapshotManager;

    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) =
            Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.env("TERM", "xterm-kitty")
            .env("TERM_PROGRAM", "kitty")
            .args(["-s", &id.to_string()]);
        let project = canonicalize_workspace(&root.join("project")).unwrap();
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), project.clone());
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let file = project.join("snapshot-private.txt");
        let snapshots =
            GitSnapshotManager::new(project, root.join("state"), database_path(&paths)).unwrap();
        fs::write(&file, "private original").unwrap();
        snapshots
            .snapshot(id, before.last().unwrap().id, std::slice::from_ref(&file))
            .await
            .unwrap();
        fs::write(&file, "private current").unwrap();

        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        assert!(String::from_utf8_lossy(&term.bytes).contains("\x1b[>5u"));
        term.send(b"KEEP_DRAFT");
        screen.wait(&mut term, &["KEEP_DRAFT"]);
        // Distinct text after each CSI-u proves the event has been processed.
        for (sequence, suffix) in [
            (b"\x1b[117;6uA".as_slice(), "A"),
            (b"\x1b[117;13uB", "AB"),
            (b"\x1b[117;5:2uC", "ABC"),
            (b"\x1b[117;5:3uD", "ABCD"),
        ] {
            term.send(sequence);
            screen.wait(&mut term, &[&format!("KEEP_DRAFT{suffix}")]);
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                "private current",
                "{mode} {suffix}"
            );
            assert!(!screen.parser.screen().contents().contains("Undid snapshot"));
        }
        term.send(b"\x15");
        screen.wait(
            &mut term,
            &["KEEP_DRAFTABCD", "Undid snapshot", "snapshot-private.txt"],
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "private original");
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            "KEEP_DRAFT",
            "snapshot-private.txt",
            "private original",
            "private current",
        ] {
            assert!(!primary.contains(hidden));
        }
    }
}

#[test]
fn session_alias_keys_cannot_open_or_create_chats_behind_a_changed_binding() {
    for mode in ["tui", "mini"] {
        for remapped in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (mut cmd, id) =
                Pty::session_fixture(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
            cmd.env("TERM", "xterm-kitty")
                .env("TERM_PROGRAM", "kitty")
                .args(["-s", &id.to_string()]);
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let keys = if remapped {
                r#"{"session.new":"f4","session.list":"f3"}"#
            } else {
                r#"{"session.new":"none","session.list":"none"}"#
            };
            fs::write(paths.data_dir.join("tui-keys.json"), keys).unwrap();
            let db = SqliteRepository::open(database_path(&paths)).unwrap();
            let before = db.load_messages(id).unwrap();
            let mut term = Pty::attach(cmd, false);
            let mut screen = WorkbenchScreen::new();
            screen.wait(&mut term, &["RECENT_REPLY"]);
            assert!(String::from_utf8_lossy(&term.bytes).contains("\x1b[>5u"));
            term.send(b"PRIVATE_ALIAS");
            screen.wait(&mut term, &["PRIVATE_ALIAS"]);
            for (sequence, marker) in [
                (b"\x1b[110;6u_AFTER_N".as_slice(), "_AFTER_N"),
                (b"\x1b[108;6u_AFTER_L", "_AFTER_L"),
                (b"\x1b[114;6u_AFTER_R", "_AFTER_R"),
            ] {
                term.send(sequence);
                screen.wait(&mut term, &[marker]);
                assert_eq!(db.list_sessions().unwrap().len(), 1, "{mode} {marker}");
                let frame = screen.parser.screen().contents();
                assert!(!frame.contains("sessions ·"), "{mode} {marker}");
            }
            let draft = "PRIVATE_ALIAS_AFTER_N_AFTER_L_AFTER_R";
            screen.wait(&mut term, &[draft, "RECENT_REPLY"]);

            if remapped {
                term.send(b"\x1bOR");
                screen.wait(&mut term, &["sessions ·", "private_title"]);
                term.send(b"\x1b[27u");
                screen.check(&mut term, &[draft], &["sessions ·"]);
                term.send(b"\x1bOSSECOND_DRAFT");
                screen.check(&mut term, &["SECOND_DRAFT"], &[draft, "RECENT_REPLY"]);
            }
            term.shutdown();
            let sessions = db.list_sessions().unwrap();
            assert_eq!(sessions.len(), if remapped { 2 } else { 1 });
            assert_eq!(db.load_messages(id).unwrap(), before);
            for chat in sessions.into_iter().filter(|chat| chat.id != id) {
                assert!(db.load_messages(chat.id).unwrap().is_empty());
            }
            let primary = Pty::primary(&term.bytes);
            for private in [
                "PRIVATE_ALIAS",
                "SECOND_DRAFT",
                "RECENT_REPLY",
                "private_title",
            ] {
                assert!(!primary.contains(private));
            }
        }
    }
}

#[test]
fn escaped_prose_quotes_follow_the_actual_find_and_source_views() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let command = Pty::fixture_command(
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
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let chat = db.list_sessions().unwrap().pop().unwrap();
        let answer = r#"[shell] hello-again

Invalid arguments for tool \"prune\".
Use \"café\" or `\"literal\"`.
Directory "C:\Program Files\Tools\""#;
        db.append_message(&Message::text(
            chat.id,
            Role::Assistant,
            answer,
            chat.created_at + 4,
        ))
        .unwrap();
        let before = db.load_messages(chat.id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        let rendered = r#"Invalid arguments for tool "prune"."#;
        let source = r#"Invalid arguments for tool \"prune\"."#;
        let common = [
            "[shell] hello-again",
            r#"Directory "C:\Program Files\Tools\""#,
        ];
        screen.check(
            &mut term,
            &[
                common[0],
                common[1],
                rendered,
                r#"Use "café" or \"literal\"."#,
            ],
            &[source],
        );
        term.send(b"\x06");
        screen.wait(&mut term, &["Find"]);
        term.send(br#""prune""#);
        screen.wait(&mut term, &["1/1", rendered]);
        term.send(b"\x1b");
        screen.check(&mut term, &[rendered], &["1/1"]);
        term.send(b"/settings markdown\r");
        screen.wait(&mut term, &["Markdown", "Rendered"]);
        term.send(b"\r\x1b[C");
        screen.wait(&mut term, &["Markdown", "Source"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &[common[0], common[1], source, r#"`\"literal\"`"#],
            &[rendered],
        );
        term.send(b"\x06");
        screen.wait(&mut term, &["Find"]);
        term.send(br#"\"prune\""#);
        screen.wait(&mut term, &["1/1", source]);
        term.send(b"\x1b");
        screen.check(&mut term, &[source], &["1/1"]);
        term.shutdown();
        assert!(!term.bytes.windows(4).any(|x| x == b"\x1b]8;"));
        let public = Pty::primary(&term.bytes);
        for private in ["prune", "hello-again", "Program Files", "literal"] {
            assert!(!public.contains(private));
        }
        assert_eq!(db.load_messages(chat.id).unwrap(), before);
    }
}
