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
