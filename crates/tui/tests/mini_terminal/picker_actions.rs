use super::*;

#[test]
fn provider_and_stash_share_a_custom_key_without_leaking_into_the_prompt_or_other_review() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let command =
            Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"model.dialog.provider":"f6","stash.delete":"f6"}}"#;
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let chat = db.list_sessions().unwrap().pop().unwrap();
        let original = db.load_messages(chat.id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"SAVED_PROMPT_FOR_MODEL\x18m");
        screen.check(
            &mut term,
            &["switch model", "F6 Connect"],
            &["Ctrl+A Connect"],
        );
        term.send(b"\x1b[17~");
        screen.check(
            &mut term,
            &["Connect a provider", "Esc Models"],
            &["Press Del", KEY],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &["F6 Connect"], &["Connect a provider"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["SAVED_PROMPT_FOR_MODEL"],
            &["F6 Connect", "Connect a provider"],
        );
        term.send(b"\x1b[20~MEMORY_SECOND\x1b[20~\x1b[21~");
        screen.wait(
            &mut term,
            &["Memory", "MEMORY_SECOND", "SAVED_PROMPT_FOR_MODEL"],
        );
        term.send(b"/second");
        screen.check(
            &mut term,
            &["Find · 1 of 2", "MEMORY_SECOND"],
            &["SAVED_PROMPT_FOR_MODEL"],
        );
        term.send(b"\x1b[17~");
        screen.check(
            &mut term,
            &["Press Del or F6 again to remove", "MEMORY_SECOND"],
            &["Ctrl+D", "Connect a provider"],
        );
        term.send(b"\x1b[17~");
        screen.check(&mut term, &["No matching drafts"], &["MEMORY_SECOND"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Memory", "SAVED_PROMPT_FOR_MODEL"],
            &["Find ·", "MEMORY_SECOND"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["RECENT_REPLY"],
            &["SAVED_PROMPT_FOR_MODEL", "MEMORY_SECOND", "newest first"],
        );
        term.shutdown();
        assert_eq!(db.load_messages(chat.id).unwrap(), original);
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let public = Pty::primary(&term.bytes);
        assert!(!public.contains("SAVED_PROMPT_FOR_MODEL") && !public.contains("MEMORY_SECOND"));
    }
}
