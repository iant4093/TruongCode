use super::*;

#[test]
fn mini_mono_preserves_unicode_content_and_keeps_private_controls_ascii_across_replay() {
    for (height, width) in [(16, 60), (30, 120)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (mut cmd, id) = Pty::session_fixture(
            root,
            "http://127.0.0.1:1",
            &["mini", "--scrollback", "--mono", "--splash"],
            None,
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        db.update_session_title(id, "Compiler audit").unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach_with_size(cmd, false, geometry(height, width));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(height.try_into().unwrap(), width.try_into().unwrap(), 0),
            parsed: 0,
        };
        term.wait("RECENT_REPLY");
        term.wait("Scrollback on");
        let primary = Pty::primary(&term.bytes);
        assert!(
            primary.contains("[T] TruongCode Mini - Compiler audit\r\n"),
            "{primary:?}"
        );
        assert!(primary.contains("> Prompt sent"));
        term.send(F12);
        screen.wait(
            &mut term,
            &[
                "[T] mini",
                "* ready",
                "private_question",
                "RECENT_REPLY",
                "Ask or type /",
            ],
        );
        let text = screen.parser.screen().contents();
        assert!(text.is_ascii(), "{text}");
        let draft = "draft ◆ › · café";
        term.send(format!("\x1b[200~{draft}\x1b[201~").as_bytes());
        screen.wait(&mut term, &[draft, "* ready"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [
            draft,
            "private_question",
            "private_followup",
            "Ask or type /",
        ] {
            assert!(!primary.contains(hidden), "{primary:?}");
        }
        assert_eq!(primary.matches("RECENT_REPLY").count(), 1);
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
    }
}
