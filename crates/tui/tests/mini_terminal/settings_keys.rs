use super::*;

#[test]
fn stash_bindings_follow_custom_and_disabled_keys_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let cmd = Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"prompt_stash":"f5","prompt.stash.pop":"<leader>r","prompt_stash_list":"f7"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(session).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"PRIVATE_STASH\x1b[20~ still here");
        screen.wait(&mut term, &["PRIVATE_STASH still here"]);
        term.send(b"\x1b[15~\x1b[20;2~\x1b[18~");
        screen.wait(&mut term, &["Memory", "PRIVATE_STASH still here", "/ Find"]);
        term.send(b"\x1b");
        screen.check(&mut term, &["RECENT_REPLY"], &["PRIVATE_STASH", "/ Find"]);
        term.send(b"\x18r");
        screen.wait(&mut term, &["PRIVATE_STASH still here"]);
        term.send(b"\x10prompt.stash.pop");
        screen.check(
            &mut term,
            &["Restore latest stashed prompt", "Ctrl+X R"],
            &["Shift+F9"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["PRIVATE_STASH still here"],
            &["Restore latest stashed prompt"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), before);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_STASH"));
        assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b]52;"));
    }
}

#[test]
fn system_settings_shortcuts_work_in_both_layouts_without_submitting_the_draft() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let cmd = Pty::fixture_command(
            dir,
            "http://127.0.0.1:1",
            &[mode],
            Some("1"),
            None,
            None,
            None,
        );
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"app.toggle.animations":"f5","app.toggle.diffwrap":"f6","app.toggle.file_context":"f7","app.toggle.paste_summary":"f8","terminal.title.toggle":"f9","opencode.settings":"f10"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.list_sessions().unwrap().pop().unwrap().id;
        let before = db.load_messages(session).unwrap();
        let mut term = Pty::attach(cmd, false);
        term.wait_for_draft_frame("RECENT_REPLY");
        term.send(b"\x1b[200~PRIVATE_SETTINGS_DRAFT\x1b[201~");
        term.wait_for_draft_frame("PRIVATE_SETTINGS_DRAFT");
        term.send(b"\x1b[15~\x1b[17~\x1b[18~\x1b[19~\x1b[20~");
        term.wait("\x1b]2;TruongCode\x07");
        term.send(b"\x1b[21~window title");
        term.wait("Search settings");
        term.wait("Terminal title");
        let raw = fs::read(paths.data_dir.join("tui-view.json")).unwrap();
        let values: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        for name in ["animations", "file_context", "paste_summary"] {
            assert_eq!(values[name], false, "{name} in {mode}");
        }
        assert_eq!(values["terminal_title"], true);
        assert_eq!(values["diff_wrap"], "column");
        assert_eq!(fs::read_to_string(&keys).unwrap(), profile);
        term.send(b"\x1bOR");
        term.resize(28, 115);
        term.wait_for_draft_frame("PRIVATE_SETTINGS_DRAFT");
        term.shutdown();
        assert_eq!(db.load_messages(session).unwrap(), before);
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_SETTINGS_DRAFT"));
        let all = String::from_utf8_lossy(&term.bytes);
        assert!(all.contains("\x1b[23;2t"));
        assert!(!all.contains("\x1b]2;PRIVATE"));
    }
}
