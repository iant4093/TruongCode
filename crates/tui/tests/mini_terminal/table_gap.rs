use super::*;

fn verify_gaps(term: &mut Pty, screen: &mut WorkbenchScreen) {
    screen.wait(
        term,
        &[
            "Packing list:",
            "Tent",
            "Stove",
            "Done.",
            "One.",
            "Two.",
            "Three.",
        ],
    );
    let source = screen.parser.screen().contents();
    let rows = source.lines().collect::<Vec<_>>();
    let row = |word: &str| {
        assert_eq!(source.matches(word).count(), 1, "{source}");
        rows.iter().position(|line| line.contains(word)).unwrap()
    };
    let packing = row("Packing list:");
    let done = row("Done.");
    assert!(rows[packing + 1].trim().is_empty(), "{source}");
    assert!(rows[packing + 2].trim_start().starts_with('┌'), "{source}");
    assert!(rows[done - 2].trim_start().starts_with('└'), "{source}");
    assert!(rows[done - 1].trim().is_empty(), "{source}");
    let first = row("One.");
    assert_eq!(row("Two."), first + 2, "{source}");
    assert_eq!(row("Three."), first + 4, "{source}");
    assert!(
        rows[first + 1].trim().is_empty() && rows[first + 3].trim().is_empty(),
        "{source}"
    );
}

#[test]
fn table_gap_and_paragraphs_survive_replay_and_multiple_private_terminal_resizes() {
    for mini in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let args: &[&str] = if mini {
            &["mini", "--replay-limit", "4"]
        } else {
            &["tui"]
        };
        let cmd = Pty::fixture_command(
            root.path(),
            "http://127.0.0.1:1",
            args,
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
        let list =
            "Packing list:\n\n| Item | Qty |\n| --- | --- |\n| Tent | 1 |\n| Stove | 2 |\n\nDone.";
        for (index, (role, body)) in [
            (Role::User, "pack"),
            (Role::Assistant, list),
            (Role::User, "count"),
            (Role::Assistant, "One.\n\nTwo.\n\nThree."),
        ]
        .into_iter()
        .enumerate()
        {
            db.append_message(&Message::text(
                chat.id,
                role,
                body,
                chat.created_at + 5 + index as i64,
            ))
            .unwrap();
        }
        let before = db.load_messages(chat.id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        verify_gaps(&mut term, &mut screen);
        // Start each parser at the resize boundary. It must see the new
        // private frame, not a match left over from the previous width.
        for (rows, cols) in [(if mini { 24u16 } else { 34 }, 60u16), (34, 36), (32, 120)] {
            let mut resized = WorkbenchScreen {
                parser: vt100::Parser::new(rows.try_into().unwrap(), cols.try_into().unwrap(), 0),
                parsed: term.bytes.len(),
            };
            term.resize(rows, cols);
            verify_gaps(&mut term, &mut resized);
        }
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for private in ["Packing list:", "Stove", "Three."] {
            assert!(!primary.contains(private));
        }
        assert_eq!(db.load_messages(chat.id).unwrap(), before);
    }
}
