use super::*;

#[test]
fn composer_drag_lost_release_replaces_only_the_fresh_highlight_in_both_private_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let mut term = Pty::launch_mode(root.path(), "http://127.0.0.1:1", &[mode], None, None);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        let original = "copy this text now";
        term.send(original.as_bytes());
        screen.wait(&mut term, &[original]);
        let (x, y) = screen
            .parser
            .screen()
            .contents()
            .lines()
            .enumerate()
            .find_map(|(row, line)| {
                let prefix = line.split_once(original)?.0;
                Some((prefix.chars().count() + 1, row + 1))
            })
            .unwrap();
        let down = |offset: usize| format!("\x1b[<0;{};{y}M", x + offset);
        let drag = |offset: usize| format!("\x1b[<32;{};{y}M", x + offset);
        let up = |offset: usize| format!("\x1b[<0;{};{y}m", x + offset);
        // Drop the first release, then send the whole second drag and
        // replacement as one burst. The user's keyboard still owns edits.
        term.send(
            [down(0), drag(3), down(10), drag(13), up(13), "Z".to_owned()]
                .concat()
                .as_bytes(),
        );
        screen.check(&mut term, &["copy this Z now"], &[original, "Copied"]);
        term.send(b"\x1b-");
        screen.check(&mut term, &[original], &["copy this Z now"]);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for text in [original, "copy this Z now"] {
            assert!(!public.contains(text));
        }
        assert!(!term.bytes.windows(5).any(|w| w == b"\x1b]52;"));
        let paths = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            root.path().join("project"),
        );
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let rows = db.list_sessions().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(db.load_messages(rows[0].id).unwrap().len(), 4);
    }
}
