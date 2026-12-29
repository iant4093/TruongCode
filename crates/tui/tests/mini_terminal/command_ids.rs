use super::*;

#[test]
fn terminal_commands_exact_ids_and_find_in_session_open_the_current_chat_without_sending() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (mut cmd, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.args(["-s", &session.to_string()]);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let saved = db.load_messages(session).unwrap();
        fs::write(
            paths.data_dir.join("tui-keys.json"),
            r#"{"session.find":"f11","session.timeline":"f7"}"#,
        )
        .unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut frame = WorkbenchScreen::new();
        frame.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEPT_COMMAND_DRAFT");
        frame.wait(&mut term, &["KEPT_COMMAND_DRAFT"]);
        for (query, label, key, title, guide) in [
            (
                "session.find",
                "Find messages",
                "F11",
                "Find ·",
                "newest first",
            ),
            (
                "session.timeline",
                "Jump to a prompt",
                "F7",
                "Timeline ·",
                "Tab Preview",
            ),
            (
                "Find in session",
                "Find messages",
                "F11",
                "Find ·",
                "newest first",
            ),
        ] {
            term.send(b"\x10");
            frame.wait(&mut term, &["Commands ·", "Switch session"]);
            term.send(query.as_bytes());
            frame.wait(&mut term, &[&format!("{query}▌"), label, key]);
            term.send(b"\r");
            frame.check(&mut term, &[title, guide], &["Commands ·"]);
            term.send(b"\x1b");
            frame.check(&mut term, &["KEPT_COMMAND_DRAFT"], &[title, "Commands ·"]);
        }
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), saved);
        assert!(!Pty::primary(&term.bytes).contains("KEPT_COMMAND_DRAFT"));
    }
}

#[test]
fn terminal_active_rename_reviews_the_visible_title_and_leaves_a_palette_draft_intact() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let (mut cmd, session) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.args(["-s", &session.to_string()]);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let saved = db.load_messages(session).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut frame = WorkbenchScreen::new();
        frame.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/rename\r");
        frame.wait(&mut term, &["Rename › private_title"]);
        term.send(b"\x15REVIEWED_NAME");
        frame.wait(&mut term, &["Rename › REVIEWED_NAME"]);
        assert_eq!(
            db.get_session(session).unwrap().unwrap().title,
            "private_title"
        );
        term.send(b"\r");
        frame.check(&mut term, &["Tab renamed"], &["Rename ›"]);
        assert_eq!(
            db.get_session(session).unwrap().unwrap().title,
            "REVIEWED_NAME"
        );
        term.send(b"PRIVATE_RENAME_DRAFT");
        frame.wait(&mut term, &["PRIVATE_RENAME_DRAFT"]);
        term.send(b"\x10session.rename");
        frame.wait(&mut term, &["session.rename", "Rename this chat"]);
        term.send(b"\r");
        frame.wait(&mut term, &["Rename › REVIEWED_NAME"]);
        term.send(b"\x1b");
        frame.check(
            &mut term,
            &["PRIVATE_RENAME_DRAFT"],
            &["Rename ›", "Open tabs"],
        );
        term.shutdown();
        assert_eq!(
            db.get_session(session).unwrap().unwrap().title,
            "REVIEWED_NAME"
        );
        assert_eq!(db.load_messages(session).unwrap(), saved);
        let primary = Pty::primary(&term.bytes);
        for name in ["REVIEWED_NAME", "PRIVATE_RENAME_DRAFT", "private_title"] {
            assert!(!primary.contains(name));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_active_rename_can_privately_suggest_then_edit_the_title() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let cassette = dir.join("title.jsonl");
        let reply = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
            .lines()
            .nth(3)
            .unwrap();
        fs::write(&cassette, format!("{reply}\n")).unwrap();
        let provider = MockCassetteServer::start(cassette).await;
        let (mut cmd, session) =
            Pty::session_fixture(dir, provider.base_url(), &[mode], None, None, None, None);
        cmd.args(["-s", &session.to_string()]);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let saved = db.load_messages(session).unwrap();
        let before = db.get_session(session).unwrap().unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEPT_RENAME_DRAFT\x10session.rename");
        screen.wait(&mut term, &["session.rename", "Rename this chat"]);
        term.send(b"\r");
        screen.wait(
            &mut term,
            &[
                "Rename › private_title",
                "Ctrl+G Suggest title",
                "sends first prompt to fixture",
            ],
        );
        assert_eq!(provider.request_count(), 0);
        term.send(b"\x07");
        screen.wait(&mut term, &["Suggested title", "greeting.txt was read"]);
        assert_eq!(db.get_session(session).unwrap().unwrap(), before);
        term.send(b"\x15REFINED_TITLE");
        screen.check(&mut term, &["Rename › REFINED_TITLE"], &["Suggested title"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["Tab renamed", "KEPT_RENAME_DRAFT"],
            &["Rename ›"],
        );
        term.shutdown();
        let requests = provider.recorded_requests();
        assert_eq!(requests.len(), 1);
        let body = &requests[0].body;
        assert!(body.contains("You create short titles") && body.contains("private_question"));
        for hidden in [
            "private_title",
            "older_reply",
            "private_followup",
            "RECENT_REPLY",
            "KEPT_RENAME_DRAFT",
            "REFINED_TITLE",
        ] {
            assert!(!body.contains(hidden), "{hidden}");
        }
        assert_eq!(
            db.get_session(session).unwrap().unwrap().title,
            "REFINED_TITLE"
        );
        assert_eq!(db.load_messages(session).unwrap(), saved);
        let public = Pty::primary(&term.bytes);
        for hidden in [
            "greeting.txt was read",
            "REFINED_TITLE",
            "KEPT_RENAME_DRAFT",
            "private_title",
        ] {
            assert!(!public.contains(hidden), "{hidden}");
        }
        provider.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_compact_chat_preserves_the_draft_and_rejects_confirming_typeahead() {
    for mode in ["tui", "mini"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let cassette = dir.join("compact.jsonl");
        let reply = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
            .lines()
            .nth(3)
            .unwrap();
        fs::write(&cassette, format!("{reply}\n")).unwrap();
        let provider = MockCassetteServer::start(cassette).await;
        let (mut cmd, session) =
            Pty::session_fixture(dir, provider.base_url(), &[mode], None, None, None, None);
        cmd.args(["-s", &session.to_string()]);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let saved = db.load_messages(session).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"PRIVATE_COMPACT_DRAFT");
        screen.wait(&mut term, &["PRIVATE_COMPACT_DRAFT"]);
        let open = b"\x10session.compact";
        let prompt = "Ctrl+Y Compact chat";
        for attempt in 0..3 {
            term.send(open);
            // Wait for the complete filter, not just the command ID already
            // visible beside its title in an earlier unfiltered frame.
            screen.wait(
                &mut term,
                &["› session.compact▌", "Compact this chat", "Commands ·"],
            );
            if attempt != 0 {
                term.send(b"\r\x19");
                screen.wait(
                    &mut term,
                    &[prompt, "Your draft and staged files stay here"],
                );
            }
            assert_eq!(provider.request_count(), 0);
            assert_eq!(db.load_messages(session).unwrap(), saved);
            if attempt != 2 {
                term.send(b"\x1b");
                screen.check(
                    &mut term,
                    &["PRIVATE_COMPACT_DRAFT"],
                    &[prompt, "Compact this chat", "Commands ·", "session.compact"],
                );
            }
        }
        term.send(b"\x19");
        screen.check(
            &mut term,
            &["context compacted", "PRIVATE_COMPACT_DRAFT"],
            &[prompt],
        );
        term.shutdown();
        let requests = provider.recorded_requests();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].body.contains("private_question"));
        assert!(!requests[0].body.contains("PRIVATE_COMPACT_DRAFT"));
        let history = db.load_messages(session).unwrap();
        assert_eq!(&history[..saved.len()], saved);
        assert_eq!(history.len(), saved.len() + 1);
        assert!(matches!(
            history.last().unwrap().parts.as_slice(),
            [opencode_core::MessagePart::Compaction { .. }]
        ));
        let public = Pty::primary(&term.bytes);
        for private in [
            "PRIVATE_COMPACT_DRAFT",
            "session.compact",
            "Compact this chat",
            prompt,
        ] {
            assert!(!public.contains(private), "{private}");
        }
        provider.shutdown().await;
    }
}
