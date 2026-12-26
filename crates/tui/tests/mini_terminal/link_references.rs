use super::*;

#[test]
fn reference_links_resolve_across_tables_and_prose_in_both_private_layouts() {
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
        let text = "Two spots by the lake:\n\n| Spot | Why |\n| --- | --- |\n| Harbor | [nearby café][cafes] |\n| Pier | [forecast][weather] |\n\nTry the [nearby café][cafes] first.\n\n[cafes]: https://example.com/cafes\n[weather]: https://example.com/weather";
        db.append_message(&Message::text(
            chat.id,
            Role::Assistant,
            text,
            chat.created_at + 5,
        ))
        .unwrap();
        let before = db.load_messages(chat.id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        let url = "https://example.com/cafes";
        screen.check(
            &mut term,
            &[
                "Harbor",
                "Pier",
                "forecast (https://example.com/weather)",
                "Try the nearby café",
                "first.",
            ],
            &["[cafes]", "[weather]"],
        );
        assert_eq!(screen.parser.screen().contents().matches(url).count(), 2);
        term.send(b"KEEP_THIS_DRAFT");
        screen.wait(&mut term, &["KEEP_THIS_DRAFT"]);
        term.send(b"\x06");
        screen.wait(&mut term, &["Find"]);
        term.send(url.as_bytes());
        screen.wait(&mut term, &["1/2", url]);
        term.send(b"\x1b");
        screen.wait(&mut term, &["KEEP_THIS_DRAFT", "Try the nearby café"]);
        term.shutdown();
        assert!(!term.bytes.windows(4).any(|x| x == b"\x1b]8;"));
        let public = Pty::primary(&term.bytes);
        for private in [url, "KEEP_THIS_DRAFT", "forecast", "[cafes]"] {
            assert!(!public.contains(private));
        }
        assert_eq!(db.load_messages(chat.id).unwrap(), before);
    }
}
