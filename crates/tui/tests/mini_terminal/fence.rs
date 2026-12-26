use super::*;

#[test]
fn private_transcript_keeps_each_shell_argument_whole_inside_a_wrapped_fence() {
    for mode in ["tui", "mini"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let command =
            Pty::fixture_command(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let chat = db.list_sessions().unwrap().pop().unwrap();
        let args = (0..9)
            .map(|i| format!("--example-{i:02}"))
            .collect::<Vec<_>>();
        let indent = if mode == "mini" { "   " } else { "" };
        let marker = "\x60\x60\x60";
        let reply = format!(
            "1. Try this\n\n{indent}{marker}sh\n{indent}example {}\n{indent}{marker}\n\nFENCE_DONE",
            args.join(" ")
        );
        db.append_message(&Message::text(
            chat.id,
            Role::Assistant,
            reply,
            chat.created_at + 5,
        ))
        .unwrap();
        let before = db.load_messages(chat.id).unwrap();
        let mut term = Pty::attach_at_width(command, false, 80);
        term.wait(ENTER);
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(30.try_into().unwrap(), 80.try_into().unwrap(), 0),
            parsed: 0,
        };
        screen.wait(&mut term, &["FENCE_DONE"]);
        let text = screen.parser.screen().contents();
        let rows = text
            .lines()
            .filter(|line| line.contains("--example"))
            .collect::<Vec<_>>();
        assert!(rows.len() > 1, "{mode}\n{text}");
        for arg in args {
            assert_eq!(text.matches(&arg).count(), 1, "{mode} {arg}\n{text}");
        }
        assert!(rows.iter().all(|line| line.contains('│')), "{mode}\n{text}");
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("--example"));
        assert_eq!(db.load_messages(chat.id).unwrap(), before);
    }
}
