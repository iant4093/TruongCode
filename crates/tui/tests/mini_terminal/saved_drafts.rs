use super::*;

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
