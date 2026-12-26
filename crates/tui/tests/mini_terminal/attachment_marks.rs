use super::*;

fn click_file(term: &mut Pty, screen: &WorkbenchScreen, label: &str, offset: usize) {
    let text = screen.parser.screen().contents();
    let (y, x) = text
        .lines()
        .enumerate()
        .find_map(|(line, row)| {
            let (prefix, _) = row.split_once(label)?;
            let cells = ratatui::text::Span::raw(prefix).width();
            assert_eq!(
                cells,
                prefix.chars().count(),
                "only the border and typed A precede the label"
            );
            Some((line + 1, cells + offset + 1))
        })
        .unwrap();
    term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
}

#[test]
fn attachment_marks_arrows_pointer_and_review_target_exact_labels_privately() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cmd = Pty::fixture_command(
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
        let row = db.list_sessions().unwrap().pop().unwrap();
        let original = db.load_messages(row.id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        for (i, name) in ["first.pdf", "second.pdf"].iter().enumerate() {
            let path = paths.workspace_root.join(name);
            fs::write(&path, b"%PDF-1.7\nsynthetic\n%%EOF").unwrap();
            term.send(format!("/attach {name}\r").as_bytes());
            screen.wait(&mut term, &[&format!("{} staged", i + 1), name]);
            fs::remove_file(path).unwrap();
        }
        term.send("界draft".as_bytes());
        screen.wait(&mut term, &["[PDF 1][PDF 2]界draft"]);
        term.send(b"\x1b[H\x1b[CZ");
        let joined = "[PDF 1]Z[PDF 2]界draft";
        screen.wait(&mut term, &[joined]);
        term.send(b"\x1b[3~");
        screen.wait(
            &mut term,
            &[
                "Attachments · 2 of 2",
                "second.pdf",
                "Del again to detach",
                "Review staged attachment",
            ],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Attachments · 2 of 2", "PDF document"],
            &[
                "Del again to detach",
                "Preparing image…",
                "Review staged attachment",
            ],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &[joined], &["Attachments · "]);
        click_file(&mut term, &screen, "[PDF 1]", 1);
        term.send(b"A");
        screen.wait(&mut term, &["A[PDF 1]Z[PDF 2]界draft"]);
        click_file(&mut term, &screen, "[PDF 1]", 5);
        term.send(b"Q");
        screen.wait(&mut term, &["A[PDF 1]QZ[PDF 2]界draft"]);
        term.send(b"\x7f");
        screen.wait(&mut term, &["A[PDF 1]Z[PDF 2]界draft"]);
        term.send(b"\x7f");
        screen.wait(
            &mut term,
            &["Attachments · 1 of 2", "first.pdf", "Del again to detach"],
        );
        term.send(b"\x1b[3~");
        screen.wait(&mut term, &["Attachments · 1 of 1", "second.pdf"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["1 staged", "1 second.pdf", "AZ界draft"],
            &["first.pdf", "[PDF 1]"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(row.id).unwrap(), original);
        let primary = Pty::primary(&term.bytes);
        for value in [
            "[PDF ",
            "界draft",
            "first.pdf",
            "second.pdf",
            "Del again to detach",
        ] {
            assert!(!primary.contains(value));
        }
    }
}

#[test]
fn attachment_marks_are_inline_for_direct_drafts_in_both_private_layouts() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let cmd = Pty::fixture_command(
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
        let row = db.list_sessions().unwrap().pop().unwrap();
        let original = db.load_messages(row.id).unwrap();
        let image = paths.workspace_root.join("photo.png");
        let document = paths.workspace_root.join("notes.pdf");
        image::RgbaImage::new(3, 2).save(&image).unwrap();
        fs::write(&document, b"%PDF-1.7\nsynthetic\n%%EOF").unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/attach photo.png\r");
        screen.wait(&mut term, &["1 staged", "1 photo.png"]);
        term.send(b"/attach notes.pdf\r");
        screen.wait(&mut term, &["2 staged", "1 photo.png", "2 notes.pdf"]);
        fs::remove_file(&image).unwrap();
        fs::remove_file(&document).unwrap();
        term.send("Explain café".as_bytes());
        let shown = "[Image 1][PDF 2]Explain café";
        screen.check(
            &mut term,
            &["2 staged", shown],
            &["1 photo.png", "2 notes.pdf"],
        );
        assert_eq!(
            screen
                .parser
                .screen()
                .contents()
                .matches("[Image 1]")
                .count(),
            1
        );
        term.send(b"\x1b-");
        screen.check(&mut term, &["[Image 1][PDF 2]Explain"], &["café"]);
        // Whitespace is a separate undo boundary.
        term.send(b"\x1b-\x1b-");
        screen.check(
            &mut term,
            &["2 staged", "1 photo.png", "2 notes.pdf"],
            &[shown, "Explain"],
        );
        term.send(b"\x1b.\x1b.\x1b.");
        screen.check(&mut term, &[shown], &["1 photo.png", "2 notes.pdf"]);
        term.send(b"\x1b[200~private paste\x1b[201~");
        screen.check(
            &mut term,
            &["1 photo.png", "2 notes.pdf", "private paste"],
            &["[PDF 2]"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(row.id).unwrap(), original);
        let primary = Pty::primary(&term.bytes);
        for value in [
            "[Image 1]",
            "[PDF 2]",
            "Explain",
            "photo.png",
            "notes.pdf",
            "private paste",
        ] {
            assert!(!primary.contains(value));
        }
        let raw = String::from_utf8_lossy(&term.bytes);
        assert!(!raw.contains("iVBOR") && !raw.contains("JVBER"));
    }
}
