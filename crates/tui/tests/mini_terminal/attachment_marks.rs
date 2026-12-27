use super::*;

#[test]
fn clear_prompt_and_restore_keep_files_in_memory_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"input_clear":"f5","prompt.stash.pop":"f6"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(session).unwrap();
        let path = paths.workspace_root.join("img.png");
        image::RgbaImage::new(3, 2).save(&path).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/attach img.png\r");
        screen.wait(&mut term, &["1 staged", "1 img.png"]);
        fs::remove_file(path).unwrap();
        term.send(b"look at this");
        screen.wait(&mut term, &["[Image 1]look at this"]);
        term.send(b"\x1b[15~");
        screen.check(
            &mut term,
            &["F6 to restore"],
            &["[Image 1]", "look at this", "1 staged"],
        );
        term.send(b"\x1b[17~");
        screen.wait(&mut term, &["[Image 1]look at this"]);
        term.send(b"\x10clear prompt");
        screen.wait(&mut term, &["Clear prompt", "F5", "staged files"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["F6 to restore"],
            &["[Image 1]", "look at this", "Clear prompt"],
        );
        term.send(b"\x1b[17~");
        screen.wait(&mut term, &["[Image 1]look at this"]);
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(fs::read_dir(&paths.data_dir).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("tui-drafts-")));
        let primary = Pty::primary(&term.bytes);
        for private in ["look at this", "img.png", "[Image 1]"] {
            assert!(!primary.contains(private), "{mode}: {private}");
        }
        let raw = String::from_utf8_lossy(&term.bytes);
        assert!(!raw.contains("iVBOR") && !raw.contains("\x1b]52;"));
    }
}

#[test]
fn restore_needs_a_painted_frame_on_shortcuts_and_unfiltered_pickers() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        fs::write(
            paths.data_dir.join("tui-keys.json"),
            r#"{"input_clear":"f5","prompt.stash.pop":"f6"}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(session).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);

        // The next key arrives in the very same terminal packet as the pop.
        term.send(b"privateDraft\x1b[15~");
        screen.check(&mut term, &["F6 to restore"], &["privateDraft"]);
        term.send(b"\x1b[17~\r");
        screen.wait(&mut term, &["privateDraft"]);
        term.send(b"_shortcut");
        screen.wait(&mut term, &["privateDraft_shortcut"]);
        term.send(b"\x1b[20~\x10stash pop");
        screen.wait(&mut term, &["Restore latest stashed prompt"]);
        term.send(b"\r\r");
        screen.check(
            &mut term,
            &["privateDraft_shortcut"],
            &["Restore latest stashed prompt"],
        );
        term.send(b"_palette");
        screen.wait(&mut term, &["privateDraft_shortcut_palette"]);
        term.send(b"\x1b[20~\x1b[21~");
        screen.wait(&mut term, &["Memory", "privateDraft_shortcut_palette"]);
        term.send(b"s");
        screen.wait(&mut term, &["Y Save copy"]);
        term.send(b"y");
        screen.wait(
            &mut term,
            &[
                "Saved drafts",
                "F5 Refresh",
                "privateDraft_shortcut_palette",
            ],
        );
        term.send(b"\r\r");
        screen.check(
            &mut term,
            &["privateDraft_shortcut_palette"],
            &["F5 Refresh"],
        );
        term.send(b"_saved");
        screen.wait(&mut term, &["privateDraft_shortcut_palette_saved"]);

        // Re-stashing the new text leaves the original memory entry intact.
        term.send(b"\x1b[20~\x1b[21~");
        screen.wait(
            &mut term,
            &["Memory", "privateDraft_shortcut_palette_saved"],
        );
        term.send(b"\r\r");
        screen.check(
            &mut term,
            &["privateDraft_shortcut_palette_saved"],
            &["Tab Saved drafts"],
        );
        term.send(b"_memory");
        screen.wait(&mut term, &["privateDraft_shortcut_palette_saved_memory"]);
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("privateDraft") && !primary.contains("Y Save copy"));
    }
}

#[test]
fn reviewed_paste_after_instructions_keeps_the_prompt_and_stages_only_the_file() {
    for mode in ["mini", "tui"] {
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
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        image::RgbaImage::new(3, 5)
            .save(paths.workspace_root.join("img.png"))
            .unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.resize(20, 60);
        screen
            .parser
            .set_size(20.try_into().unwrap(), 60.try_into().unwrap());
        term.send(b"look at \x1b[200~img.png\x1b[201~");
        screen.check(
            &mut term,
            &["look at img.png"],
            &["[Image 1]", "Review attachment"],
        );
        term.send(b"\x18-");
        screen.check(
            &mut term,
            &[
                "Review attachment",
                "Keeps prompt",
                "img.png",
                "Ctrl+Y Read",
            ],
            &["look at", "[Image 1]"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["look at img.png"],
            &["[Image 1]", "Review attachment"],
        );
        term.send(b"\x18-");
        screen.wait(
            &mut term,
            &["Review attachment", "Keeps prompt", "Ctrl+Y Read"],
        );
        term.send(b"\x19");
        screen.check(
            &mut term,
            &["look at [Image 1]"],
            &["Review attachment", "img.png"],
        );
        term.send(b" next");
        screen.check(&mut term, &["look at [Image 1] next"], &["img.png"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for private in ["look at", "img.png", "Review attachment", "[Image 1]"] {
            assert!(!primary.contains(private), "{mode}: {private}");
        }
        let raw = String::from_utf8_lossy(&term.bytes);
        assert!(!raw.contains("iVBOR") && !raw.contains("\x1b]52;"));
    }
}

#[test]
fn reviewed_project_paths_require_a_complete_fresh_private_frame() {
    for mode in ["mini", "tui"] {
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
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        let docs = paths.workspace_root.join("docs");
        fs::create_dir_all(&docs).unwrap();
        image::RgbaImage::new(3, 5)
            .save(docs.join("photo one.png"))
            .unwrap();
        fs::write(docs.join("plan.pdf"), b"%PDF-1.7\nPRIVATE_BODY\n%%EOF").unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"\x1b[200~\"docs/photo one.png\"\x1b[201~");
        screen.check(
            &mut term,
            &["\"docs/photo one.png\""],
            &["1 staged", "Review attachment"],
        );
        term.send(b"\x18-\x19");
        screen.check(
            &mut term,
            &[
                "Review attachment",
                "docs/photo one.png",
                "Ctrl+Y Read and stage",
            ],
            &["1 staged"],
        );
        term.resize(8, 32);
        screen
            .parser
            .set_size(8.try_into().unwrap(), 32.try_into().unwrap());
        screen.check(
            &mut term,
            &["Enlarge to review"],
            &["Ctrl+Y", "photo one.png"],
        );
        term.send(b"\x19");
        term.resize(30, 120);
        screen
            .parser
            .set_size(30.try_into().unwrap(), 120.try_into().unwrap());
        screen.check(
            &mut term,
            &["Review attachment", "image/png", "Ctrl+Y Read and stage"],
            &["1 staged"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["\"docs/photo one.png\""],
            &["Review attachment", "1 staged"],
        );
        term.send(b"\x18-");
        screen.wait(&mut term, &["Review attachment", "docs/photo one.png"]);
        term.send(b"\r\x19");
        screen.wait(&mut term, &["1 staged", "1 photo one.png"]);
        term.send(b"\x1b[200~/attach docs/plan.pdf\x1b[201~");
        screen.wait(&mut term, &["/attach docs/plan.pdf"]);
        term.send(b"\x18-");
        screen.wait(
            &mut term,
            &["Review attachment", "docs/plan.pdf", "application/pdf"],
        );
        fs::rename(docs.join("plan.pdf"), docs.join("replaced.pdf")).unwrap();
        fs::write(docs.join("plan.pdf"), b"%PDF-1.7\nCHANGED_BODY\n%%EOF").unwrap();
        term.send(b"\x19");
        screen.check(
            &mut term,
            &[
                "File unavailable or changed",
                "/attach docs/plan.pdf",
                "1 staged",
            ],
            &["2 staged"],
        );
        term.send(b"\x18-");
        screen.wait(&mut term, &["Review attachment", "docs/plan.pdf"]);
        term.send(b"\x19");
        screen.wait(&mut term, &["2 staged", "2 plan.pdf"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for private in [
            "docs/",
            "plan.pdf",
            "photo one.png",
            "Review attachment",
            "Read and stage",
        ] {
            assert!(!primary.contains(private), "{mode}: {private}");
        }
        let raw = String::from_utf8_lossy(&term.bytes);
        for private in ["PRIVATE_BODY", "CHANGED_BODY", "iVBOR", "JVBER", "\x1b]52;"] {
            assert!(!raw.contains(private));
        }
        assert_eq!(db.load_messages(id).unwrap(), before);
    }
}

#[test]
fn pasted_attachment_paths_stay_as_text_in_both_private_layouts() {
    for mode in ["mini", "tui"] {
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
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        image::RgbaImage::new(2, 2)
            .save(paths.workspace_root.join("photo.png"))
            .unwrap();
        fs::write(
            paths.workspace_root.join("plan one.pdf"),
            b"%PDF-1.7\nsynthetic\n%%EOF",
        )
        .unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"\x1b[200~/attach photo.png\x1b[201~\r");
        screen.check(
            &mut term,
            &["/attach photo.png", "Retype /attach"],
            &["1 staged"],
        );
        term.send(&[0x7f; "/attach photo.png".len()]);
        term.send(b"/attach photo.png\r");
        screen.wait(&mut term, &["1 staged", "1 photo.png"]);
        term.send(b"/attach \x1b[200~\"plan one.pdf\"\x1b[201~\rX");
        screen.check(
            &mut term,
            &["/attach \"plan one.pdf\"X", "1 staged"],
            &["2 staged", "2 plan one.pdf"],
        );
        term.send(&[0x7f; "/attach \"plan one.pdf\"X".len()]);
        term.send(b"/attach \"plan one.pdf\"\r");
        screen.wait(&mut term, &["2 staged", "1 photo.png", "2 plan one.pdf"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for private in ["photo.png", "plan one.pdf", "Retype /attach"] {
            assert!(!primary.contains(private));
        }
        let raw = String::from_utf8_lossy(&term.bytes);
        assert!(!raw.contains("iVBOR") && !raw.contains("JVBER"));
    }
}

#[test]
fn folded_paste_boundaries_are_atomic_with_an_adjacent_staged_file() {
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
        let path = paths.workspace_root.join("local.pdf");
        fs::write(&path, b"%PDF-1.7\nsynthetic\n%%EOF").unwrap();
        term.send(b"/attach local.pdf\r");
        screen.wait(&mut term, &["1 staged", "1 local.pdf"]);
        fs::remove_file(path).unwrap();
        term.send("a界".as_bytes());
        screen.wait(&mut term, &["[PDF 1]a界"]);
        term.send(b"\x1b[200~ONE\nPRIVATE_MIDDLE\nTHREE\x1b[201~");
        screen.check(
            &mut term,
            &["1 local.pdf", "a界[Pasted 3 lines]"],
            &["[PDF 1]", "PRIVATE_MIDDLE"],
        );
        term.send(b"\x1b[DX");
        screen.check(&mut term, &["a界X[Pasted 3 lines]"], &["PRIVATE_MIDDLE"]);
        term.send(b"\x1b[CY");
        screen.check(&mut term, &["a界X[Pasted 3 lines]Y"], &["PRIVATE_MIDDLE"]);
        term.send(b"\x18v");
        screen.check(
            &mut term,
            &["a界XONE", "PRIVATE_MIDDLE", "THREEY"],
            &["[Pasted"],
        );
        term.send(b"\x1b[D\x1b[DR");
        screen.wait(&mut term, &["THREREY"]);
        term.shutdown();
        assert_eq!(db.load_messages(row.id).unwrap(), original);
        let primary = Pty::primary(&term.bytes);
        for private in ["PRIVATE_MIDDLE", "local.pdf", "[Pasted 3 lines]", "a界"] {
            assert!(!primary.contains(private));
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b]52;"));
    }
}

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
fn double_click_and_shift_arrow_select_only_the_virtual_label() {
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
        let file = paths.workspace_root.join("private.pdf");
        fs::write(&file, b"%PDF-1.7\nsynthetic\n%%EOF").unwrap();
        term.send(b"/attach private.pdf\r");
        screen.wait(&mut term, &["1 staged", "1 private.pdf"]);
        fs::remove_file(file).unwrap();
        term.send("界tail".as_bytes());
        screen.wait(&mut term, &["[PDF 1]界tail"]);
        for _ in 0..2 {
            click_file(&mut term, &screen, "[PDF 1]", 5);
        }
        // An ordinary click would put X *after* the wide character.
        term.send(b"\x1b[CX");
        screen.wait(&mut term, &["[PDF 1]X界tail"]);
        term.send(b"\x1b[H\x1b[1;2C\x1b[CY");
        screen.wait(&mut term, &["[PDF 1]YX界tail"]);
        term.send(b"\x1b[H\x1b[1;2C\r\rZ");
        screen.check(
            &mut term,
            &["1 staged", "[PDF 1]ZYX界tail"],
            &["private.pdf", "Attachments ·"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(row.id).unwrap(), original);
        let primary = Pty::primary(&term.bytes);
        for value in ["[PDF 1]", "界tail", "private.pdf"] {
            assert!(!primary.contains(value));
        }
        let raw = String::from_utf8_lossy(&term.bytes);
        assert!(!raw.contains("JVBER") && !raw.contains("\x1b]52;"));
    }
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pasted_image_review_shows_a_private_thumbnail_and_sends_the_approved_bytes_once() {
    for (mode, previews) in [
        ("mini", true),
        ("mini", false),
        ("tui", true),
        ("tui", false),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let cassette = root.join("one-turn.jsonl");
        let answer = include_str!("../../../../tests/cassettes/e2e/phase1_headless_gate.jsonl")
            .lines()
            .nth(3)
            .unwrap();
        fs::write(&cassette, format!("{answer}\n")).unwrap();
        let server = MockCassetteServer::start(cassette).await;
        let command = Pty::fixture_command(
            root,
            server.base_url(),
            &[mode, "--color=always"],
            None,
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"));
        fs::write(
            paths.data_dir.join("tui-view.json"),
            serde_json::json!({"image_previews":previews}).to_string(),
        )
        .unwrap();
        let file = paths.workspace_root.join("scene-one.png");
        image::RgbaImage::from_pixel(7, 6, image::Rgba([122, 30, 80, 255]))
            .save(&file)
            .unwrap();
        let expected = opencode_core::encode_base64(&fs::read(&file).unwrap());
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"identify it \x1b[200~scene-one.png\x1b[201~");
        screen.check(
            &mut term,
            &["identify it scene-one.png"],
            &["▀", "[Image 1]"],
        );
        term.send(b"\x18-");
        screen.check(
            &mut term,
            &["Review attachment", "scene-one.png", "Ctrl+Y Read"],
            &["▀"],
        );
        assert_eq!(server.request_count(), 0);
        term.send(b"\x19");
        // Inline marks and the named thumbnail tray are alternative
        // projections. Both must bind the same bytes and draft.
        if previews {
            screen.check(
                &mut term,
                &["identify it", "1 scene-one.png", "1 staged", "▀"],
                &["Review attachment", "[Image 1]"],
            );
        } else {
            screen.check(
                &mut term,
                &["identify it [Image 1]"],
                &["Review attachment", "scene-one.png", "▀"],
            );
        }
        assert_eq!(server.request_count(), 0);
        fs::remove_file(&file).unwrap();
        term.send(b"please");
        if previews {
            screen.check(
                &mut term,
                &["identify it please", "1 scene-one.png", "1 staged", "▀"],
                &["[Image 1]"],
            );
        } else {
            screen.check(
                &mut term,
                &["identify it [Image 1]please"],
                &["scene-one.png", "▀"],
            );
        }
        term.send(b"\r");
        screen.wait(
            &mut term,
            &[
                "All done",
                if mode == "mini" {
                    "Done ·"
                } else {
                    "Turn complete"
                },
            ],
        );
        term.shutdown();
        let requests = server.recorded_requests();
        assert_eq!(requests.len(), 1);
        let request = requests[0].json();
        let last = request["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["role"], "user");
        let content = last["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["text"], "identify it please");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], expected);
        assert!(!requests[0].body.contains("scene-one.png"));
        let public = Pty::primary(&term.bytes);
        for private in [
            "▀",
            "[Image 1]",
            "Review attachment",
            "scene-one.png",
            "identify it",
            "iVBOR",
        ] {
            assert!(!public.contains(private), "{mode} {private}");
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("iVBOR"));
        server.shutdown().await;
    }
}
