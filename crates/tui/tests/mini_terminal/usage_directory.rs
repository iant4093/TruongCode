use super::*;

#[test]
fn usage_and_folder_keys_stay_local_with_the_same_draft_in_both_layouts() {
    for mode in ["mini", "tui"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        fs::write(
            paths.data_dir.join("tui-keys.json"),
            r#"{"keybinds":{"session.cd":"f6","usage.show":"f7"}}"#,
        )
        .unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        let draft = "LOCAL_STEP_REVIEW";
        term.send(draft.as_bytes());
        screen.wait(&mut term, &[draft]);
        term.send(b"\x1b[18~");
        screen.wait(&mut term, &["Step usage"]);
        term.send(b"\x1b");
        screen.check(&mut term, &[draft], &["Step usage"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands ·", "Switch session"]);
        term.send(b"usage.show");
        screen.wait(&mut term, &["usage.show▌", "Inspect usage by reply", "F7"]);
        term.send(b"\r");
        screen.check(&mut term, &["Step usage"], &["Commands ·"]);
        term.send(b"\x1b");
        screen.check(&mut term, &[draft], &["Step usage", "Commands ·"]);
        term.send(b"\x1b[17~");
        screen.check(&mut term, &["Draft kept", draft], &["/cd "]);
        for _ in draft.bytes() {
            term.send(b"\x7f");
        }
        screen.check(&mut term, &["RECENT_REPLY"], &[draft]);
        term.send(b"\x1b[17~");
        screen.wait(&mut term, &["/cd "]);
        term.send(b"SUBFOLDER_DRAFT_ONLY");
        screen.wait(&mut term, &["/cd SUBFOLDER_DRAFT_ONLY"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for text in [draft, "Step usage", "SUBFOLDER_DRAFT_ONLY"] {
            assert!(!primary.contains(text));
        }
        assert_eq!(db.load_messages(id).unwrap(), before);
    }
}
