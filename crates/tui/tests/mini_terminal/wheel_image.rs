use super::*;

// A repaint, its cursor and the last few terminal cells can arrive
// in separate reads. Wait for the exact cell before sending another key.
#[track_caller]
fn cursor_after(term: &mut Pty, screen: &mut WorkbenchScreen, line: &str, offset: u16) {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        screen.parser.process(&term.bytes[screen.parsed..]);
        screen.parsed = term.bytes.len();
        let view = screen.parser.screen();
        let text = view.contents();
        let cursor = view.cursor_position();
        if text.lines().enumerate().any(|(y, row)| {
            row.find(line).is_some_and(|i| {
                let start = row[..i].chars().count();
                y == usize::from(cursor.0) && start + usize::from(offset) == usize::from(cursor.1)
            })
        }) {
            term.mark = screen.parsed;
            return;
        }
        assert!(
            Instant::now() < deadline && term.child.try_wait().unwrap().is_none(),
            "Expected {line:?} + {offset}, saw {cursor:?} on\n{text}"
        );
        term.pump();
    }
}

#[test]
fn wheel_up_from_eight_cells_lands_before_the_staged_image_in_both_private_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let (mut cmd, id) = Pty::session_fixture(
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
        let before = db.load_messages(id).unwrap();
        image::RgbaImage::new(4, 3)
            .save(paths.workspace_root.join("img.png"))
            .unwrap();
        cmd.args(["-s", &id.to_string()]);
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"top \x1b[200~img.png\x1b[201~");
        screen.wait(&mut term, &["top img.png"]);
        term.send(b"\x18-");
        screen.wait(
            &mut term,
            &["Review attachment", "Ctrl+Y Read", "Keeps prompt"],
        );
        term.send(b"\x19");
        screen.wait(&mut term, &["top [Image 1]"]);
        term.send(b" end");
        for i in 1..=12 {
            term.send(format!("\nline {i:02}x").as_bytes());
        }
        cursor_after(&mut term, &mut screen, "line 12x", 8);
        let y = screen.parser.screen().cursor_position().0 + 1;
        let wheel = format!("\x1b[<64;40;{y}M");
        term.send(wheel.repeat(11).as_bytes());
        cursor_after(&mut term, &mut screen, "line 01x", 8);
        term.send(wheel.as_bytes());
        cursor_after(&mut term, &mut screen, "top [Image 1] end", 4);
        term.send(b"X");
        screen.check(
            &mut term,
            &["top X[Image 1] end", "line 01x"],
            &["img.png", "[Image 2]"],
        );
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in ["img.png", "[Image 1]", "line 12x", "top X"] {
            assert!(!primary.contains(hidden), "{primary:?}");
        }
        assert_eq!(db.load_messages(id).unwrap(), before);
    }
}
