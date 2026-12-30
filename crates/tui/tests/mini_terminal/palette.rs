use super::*;

#[test]
fn palette_search_and_caret_stay_in_the_live_terminal_heading_only() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let mut term = Pty::launch_mode(root.path(), "http://127.0.0.1:1", &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"TITLE_DRAFT");
        screen.wait(&mut term, &["TITLE_DRAFT"]);
        term.send(b"\x10");
        screen.wait(
            &mut term,
            &["Commands · 1/", "▌Search commands", "Switch session"],
        );
        let rows =
            |screen: &WorkbenchScreen| screen.parser.screen().rows(0, 120).collect::<Vec<_>>();
        let opening = rows(&screen);
        let title = opening
            .iter()
            .position(|line| line.contains("Commands · 1/"))
            .unwrap();
        assert!(opening[title].contains("▌Search commands"));
        assert!(opening[title].contains("Ctrl+P"));
        assert!(opening[title + 2].contains("Switch session"));
        term.send(b"settings speed");
        screen.check(
            &mut term,
            &["settings speed▌", "Scroll speed"],
            &["Search commands"],
        );
        let filtered = rows(&screen);
        assert!(filtered[title].contains("settings speed▌"));
        assert!(filtered[title].contains("Commands · 1/"));
        assert!(filtered[title + 2].contains("Scroll speed"));
        term.send(b"\x1b[D");
        screen.wait(&mut term, &["settings spee▌d"]);
        assert!(rows(&screen)[title].contains("settings spee▌d"));
        term.send(b"\x15PRIVATE_QUERY");
        screen.wait(&mut term, &["PRIVATE_QUERY▌", "No matches."]);
        let empty = rows(&screen);
        assert!(empty[title].contains("PRIVATE_QUERY▌"));
        assert!(empty[title].contains("Commands · 0/0 · Ctrl+P"));
        assert!(empty[title + 2].contains("No matches."));
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["TITLE_DRAFT"],
            &["Commands ·", "PRIVATE_QUERY"],
        );
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        let raw = String::from_utf8_lossy(&term.bytes);
        for private in ["TITLE_DRAFT", "PRIVATE_QUERY", "settings speed"] {
            assert!(!primary.contains(private));
            for title in raw.split("\x1b]2;").skip(1) {
                assert!(!title
                    .split(['\x07', '\x1b'])
                    .next()
                    .unwrap()
                    .contains(private));
            }
        }
        assert!(!raw.contains("\x1b]52;"));
    }
}

#[test]
fn palette_pointer_reviews_the_displayed_row_and_drains_queued_enter_in_both_layouts() {
    fn cell(screen: &WorkbenchScreen, label: &str) -> (usize, usize) {
        screen
            .parser
            .screen()
            .rows(0, 120)
            .enumerate()
            .find_map(|(y, line)| {
                let (left, _) = line.split_once(label)?;
                Some((left.chars().count() + 1, y + 1))
            })
            .unwrap_or_else(|| panic!("missing {label} in {}", screen.parser.screen().contents()))
    }

    fn click(term: &mut Pty, (x, y): (usize, usize)) {
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m\r").as_bytes());
    }

    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"PALETTE_POINTER_DRAFT\x10");
        screen.wait(&mut term, &["Commands · 1/", "Switch session", "New chat"]);
        let (x, y) = cell(&screen, "New chat");
        click(&mut term, (x, y));
        screen.check(&mut term, &["Commands · 2/"], &["click again to open"]);
        term.send(format!("\x1b[<64;{x};{y}M\r").as_bytes());
        screen.wait(&mut term, &["Commands · 1/"]);
        term.send(b"model");
        screen.wait(&mut term, &["› model▌", "Choose a model"]);
        click(&mut term, cell(&screen, "Choose a model"));
        screen.check(
            &mut term,
            &["Enter or click again to open"],
            &["switch model · current"],
        );
        click(&mut term, cell(&screen, "Choose a model"));
        screen.check(
            &mut term,
            &["switch model · current fixture"],
            &["Commands ·", "click again to open"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["PALETTE_POINTER_DRAFT"],
            &["switch model · current"],
        );
        term.shutdown();
        assert_eq!(db.list_sessions().unwrap().len(), 1);
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for private in [
            "PALETTE_POINTER_DRAFT",
            "Enter or click again to open",
            "› model",
        ] {
            assert!(!primary.contains(private));
        }
    }
}
