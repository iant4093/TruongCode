use super::*;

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
