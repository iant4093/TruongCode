use super::*;

#[test]
fn terminal_stash_unicode_paste_threshold_and_pointer_use_original_character_offsets() {
    let boundary = format!("QN_EDGE1{}", "🌊".repeat(71));
    let long = format!("QN_EDGE12{}", "🌊".repeat(71));
    for mode in ["tui", "mini", "scrollback"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let url = "http://127.0.0.1:1";
        let mut term = if mode == "scrollback" {
            Pty::launch(dir, url, &["--replay-limit", "1"])
        } else {
            Pty::launch_mode(dir, url, &[mode], None, None)
        };
        term.wait("RECENT_REPLY");
        if mode == "scrollback" {
            term.wait("Scrollback on");
        }
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        let mut screen = WorkbenchScreen::new();
        term.send(format!("\x1b[200~{boundary}\x1b[201~").as_bytes());
        screen.check(&mut term, &["QN_EDGE1"], &["[Pasted"]);
        term.send(b"\x1b-");
        screen.check(&mut term, &["RECENT_REPLY"], &["QN_EDGE1"]);
        term.send(
            format!("lead abc\x1b[1;2D\x1b[1;2D\x1b[1;2D\x1b[200~{long}\x1b[201~!").as_bytes(),
        );
        let folded = "lead [Pasted 80 chars]!";
        screen.check(&mut term, &[folded], &["QN_EDGE", "abc"]);
        let (x, y) = screen
            .parser
            .screen()
            .contents()
            .lines()
            .enumerate()
            .find_map(|(row, line)| {
                let (before, _) = line.split_once(folded)?;
                Some((before.chars().count() + 9, row + 1))
            })
            .unwrap();
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m").as_bytes());
        screen.check(&mut term, &["lead QN_EDGE12"], &["[Pasted", "abc"]);
        term.send(b"\x18v");
        screen.check(&mut term, &[folded], &["QN_EDGE"]);
        term.send(b"\x1b[20~\x1b[21~");
        screen.check(&mut term, &["Memory", folded], &["QN_EDGE"]);
        term.send(b"\r\r");
        screen.check(&mut term, &[folded], &["Memory", "QN_EDGE"]);
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert!(!Pty::primary(&term.bytes).contains("QN_EDGE"));
        assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b]52;"));
    }
}

#[test]
fn terminal_stash_launched_draft_undo_restores_the_original_memory_only_boundary() {
    for mode in ["tui", "mini", "scrollback"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let url = "http://127.0.0.1:1";
        let initial = "/fast QM_EXTERNAL";
        let mut term = if mode == "scrollback" {
            Pty::launch(dir, url, &["--replay-limit", "2", "--prompt", initial])
        } else {
            Pty::launch_mode(dir, url, &[mode, "--prompt", initial], None, None)
        };
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", initial]);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        term.send(b"\x1b");
        screen.check(&mut term, &["QM_EXTERNAL"], &[initial]);
        for edit in [false, true] {
            if edit {
                term.send(b"x");
                screen.wait(&mut term, &["QM_EXTERNALx"]);
                term.send(b"\x1b-");
                screen.check(&mut term, &["QM_EXTERNAL"], &["QM_EXTERNALx"]);
            }
            term.send(b"\x1b[20~\x1b[21~");
            screen.check(
                &mut term,
                &["Memory only", "QM_EXTERNAL"],
                &["S Review saving", "Y Save copy"],
            );
            term.send(b"\x1b");
            screen.check(
                &mut term,
                &["RECENT_REPLY"],
                &["Memory only", "QM_EXTERNAL"],
            );
            term.send(b"\x1b[20;2~");
            screen.check(&mut term, &["QM_EXTERNAL"], &["Memory only", initial]);
        }
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert!(!Pty::primary(&term.bytes).contains("QM_EXTERNAL"));
        assert!(!std::fs::read_dir(paths.data_dir).unwrap().any(|f| f
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("tui-drafts-")));
    }
}

#[test]
fn terminal_stash_save_reviews_all_lines_privately_before_accepting_a_separate_key() {
    let prompt = (0..46)
        .map(|row| format!("QJ_PRIVATE_{row:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    for mode in ["tui", "mini", "scrollback"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let url = "http://127.0.0.1:1";
        let mut term = if mode == "scrollback" {
            Pty::launch(dir, url, &["--replay-limit", "1"])
        } else {
            Pty::launch_mode(dir, url, &[mode], None, None)
        };
        term.wait("RECENT_REPLY");
        if mode == "scrollback" {
            term.wait("Scrollback on");
        }
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        let mut screen = WorkbenchScreen::new();
        term.send(format!("\x1b[200~{prompt}\x1b[201~").as_bytes());
        screen.check(&mut term, &["[Pasted 46 lines]"], &["QJ_PRIVATE"]);
        term.send(b"\x1b[20~\x1b[21~");
        screen.check(
            &mut term,
            &["Memory", "S Review saving a copy", "[Pasted 46 lines]"],
            &["QJ_PRIVATE"],
        );
        term.send(b"sy");
        screen.check(
            &mut term,
            &[
                "Save memory draft 1?",
                "QJ_PRIVATE_00",
                "Rows 1–",
                "of 46",
                "local app data",
                "PgDn to review more",
            ],
            &["Y Save copy", "QJ_PRIVATE_45"],
        );
        term.send(b"\x1b[6~y");
        screen.check(
            &mut term,
            &["QJ_PRIVATE_24", "PgDn to review more"],
            &["QJ_PRIVATE_00", "QJ_PRIVATE_45", "Y Save copy"],
        );
        // A Y queued beside the last PageDown has not seen
        // the last lines. The changed review must still be open.
        term.send(b"\x1b[6~y");
        screen.check(
            &mut term,
            &["QJ_PRIVATE_45", "–46 of 46", "Y Save copy"],
            &["QJ_PRIVATE_00", "PgDn to review more"],
        );
        term.send(b"\x1b[5~");
        screen.check(
            &mut term,
            &["QJ_PRIVATE_08", "PgDn to review more"],
            &["QJ_PRIVATE_45", "Y Save copy"],
        );
        term.send(b"\x1b[6~");
        screen.wait(&mut term, &["QJ_PRIVATE_45", "Y Save copy"]);
        term.send(b"y");
        screen.check(
            &mut term,
            &["Saved drafts", "QJ_PRIVATE_00", "F5 Refresh"],
            &["QJ_PRIVATE_45", "Save memory draft"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["RECENT_REPLY"],
            &["Saved drafts", "QJ_PRIVATE"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("QJ_PRIVATE") && !primary.contains("Save memory draft"));
    }
}

#[test]
fn terminal_stash_saved_read_pages_are_private_and_leave_an_occupied_prompt_intact() {
    let prompt = (0..33)
        .map(|row| format!("QK_PRIVATE_{row:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    for mode in ["tui", "mini", "scrollback"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let url = "http://127.0.0.1:1";
        let mut term = if mode == "scrollback" {
            Pty::launch(dir, url, &["--replay-limit", "1"])
        } else {
            Pty::launch_mode(dir, url, &[mode], None, None)
        };
        term.wait("RECENT_REPLY");
        if mode == "scrollback" {
            term.wait("Scrollback on");
        }
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        let mut screen = WorkbenchScreen::new();
        term.send(format!("\x1b[200~{prompt}\x1b[201~").as_bytes());
        screen.wait(&mut term, &["[Pasted 33 lines]"]);
        term.send(b"\x1b[20~\x1b[21~");
        screen.wait(&mut term, &["Memory", "S Review saving a copy"]);
        term.send(b"s");
        screen.wait(
            &mut term,
            &[
                "Save memory draft 1?",
                "QK_PRIVATE_00",
                "PgDn to review more",
            ],
        );
        term.send(b"\x1b[6~");
        screen.wait(&mut term, &["QK_PRIVATE_32", "Y Save copy"]);
        term.send(b"y");
        screen.check(
            &mut term,
            &["Saved drafts", "QK_PRIVATE_00", "Right Read"],
            &["QK_PRIVATE_32"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["RECENT_REPLY"],
            &["Saved drafts", "QK_PRIVATE"],
        );
        term.send(b"writing something else\x1b[21~");
        screen.wait(&mut term, &["Memory", "Tab Saved drafts"]);
        term.send(b"\t/qk_pri");
        screen.check(
            &mut term,
            &["Saved drafts · Find · 1 of 1", "/ qk_pri", "Right Read"],
            &["QK_PRIVATE_32"],
        );
        term.send(b"\x1b[C\ry\x1b[3~");
        screen.check(
            &mut term,
            &["Saved draft 1 · Read only", "QK_PRIVATE_01", "PgUp/PgDn"],
            &["QK_PRIVATE_32", "Y Copy", "Y Delete"],
        );
        term.send(b"\x1b[6~\r\x04y");
        screen.check(
            &mut term,
            &["Read only", "QK_PRIVATE_32", "Esc Back"],
            &["QK_PRIVATE_00", "Y Delete"],
        );
        // Neither this buffered Enter nor a buffered character can
        // choose a row or modify the search when the viewer exits.
        term.send(b"\x03\rz");
        screen.check(
            &mut term,
            &["Saved drafts · Find · 1 of 1", "/ qk_pri", "Enter Copy"],
            &["QK_PRIVATE_32", "/ qk_priz", "Read only"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Saved drafts · This project", "QK_PRIVATE_00"],
            &["Read only", "QK_PRIVATE_32"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["writing something else"],
            &["Saved drafts", "QK_PRIVATE"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("QK_PRIVATE") && !primary.contains("Saved draft 1"));
    }
}

#[test]
fn terminal_stash_memory_read_is_private_and_leaves_the_occupied_editor_untouched() {
    let text = (0..33)
        .map(|i| format!("QU_MEMORY_{i:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    for mode in ["tui", "mini", "scrollback"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let url = "http://127.0.0.1:1";
        let mut term = if mode == "scrollback" {
            Pty::launch(dir, url, &["--replay-limit", "1"])
        } else {
            Pty::launch_mode(dir, url, &[mode], None, None)
        };
        term.wait("RECENT_REPLY");
        if mode == "scrollback" {
            term.wait("Scrollback on");
        }
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let id = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(id).unwrap();
        let mut screen = WorkbenchScreen::new();
        term.send(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        screen.wait(&mut term, &["[Pasted 33 lines]"]);
        // Right in the same terminal read as F10 or the filter cannot
        // authorize a disclosure before the chosen row actually paints.
        term.send(b"\x1b[20~another note\x1b[21~\x1b[C");
        screen.check(
            &mut term,
            &["Memory", "Tab Saved drafts", "Right Read"],
            &["QU_MEMORY_"],
        );
        term.send(b"/pasted\x1b[C");
        screen.check(
            &mut term,
            &["Memory · Find · 1 of 1", "/ pasted", "Right Read"],
            &["QU_MEMORY_", "Read only"],
        );
        assert!(!String::from_utf8_lossy(&term.bytes).contains("QU_MEMORY_"));
        term.send(b"\x1b[C\ry\x1b[3~");
        screen.check(
            &mut term,
            &["Memory draft 1 · Read only", "QU_MEMORY_01", "PgUp/PgDn"],
            &["QU_MEMORY_32", "Y Save", "Y Delete"],
        );
        term.send(b"\x1b[6~\r\x04y");
        screen.check(
            &mut term,
            &["Read only", "QU_MEMORY_32", "Esc Back"],
            &["QU_MEMORY_00", "Y Delete"],
        );
        term.send(b"\x03\rz");
        screen.check(
            &mut term,
            &["Memory · Find · 1 of 1", "/ pasted", "Enter Restore"],
            &["QU_MEMORY_", "/ pastedz", "Read only"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Memory", "Tab Saved drafts"],
            &["Find · 1 of 1", "QU_MEMORY_"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["another note"],
            &["Tab Saved drafts", "QU_MEMORY_"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("QU_MEMORY_") && !primary.contains("Memory draft 1"));
        assert!(!std::fs::read_dir(dir.join("data"))
            .unwrap()
            .any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("tui-drafts-")));
    }
}
