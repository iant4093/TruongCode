use super::*;

#[test]
fn worker_profile_selects_the_painted_child_only_in_the_worker_list_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let command =
            Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let profile = r#"{"keybinds":{"composer.subagent.down":"f7","composer.subagent.select":"f6","composer.shell.kill":"f6"}}"#;
        let keys = paths.data_dir.join("tui-keys.json");
        fs::write(&keys, profile).unwrap();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let root_chat = db.list_sessions().unwrap().remove(0);
        let add = |text: &str| {
            let worker = db
                .create_session(
                    &NewSession::new(root_chat.workspace_path.clone(), "fixture")
                        .with_parent_id(root_chat.id),
                )
                .unwrap();
            db.append_message(&Message::text(worker.id, Role::Assistant, text, 1000))
                .unwrap();
            worker.id.to_string()
        };
        let first = add("PRIVATE_FIRST_REPORT");
        let second = add("PRIVATE_SECOND_REPORT");
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/workers\r");
        screen.check(
            &mut term,
            &["Up/F7  Select", "F6  Open read-only", "Selected  "],
            &["PRIVATE_"],
        );
        let visible = screen.parser.screen().contents();
        let (id, label, other) = if visible.contains(&first) {
            (&second, "PRIVATE_SECOND_REPORT", "PRIVATE_FIRST_REPORT")
        } else {
            assert!(visible.contains(&second), "{visible}");
            (&first, "PRIVATE_FIRST_REPORT", "PRIVATE_SECOND_REPORT")
        };
        // Enter has been replaced and cannot open the first row. F7
        // selects only within this list, then Tab still opens details.
        term.send(b"\r\x1b[18~");
        screen.check(&mut term, &[&format!("Selected  {id}")], &["PRIVATE_"]);
        term.send(b"\t");
        screen.wait(&mut term, &["Worker details", id]);
        term.send(b"\x1b[17~\x1b");
        screen.check(
            &mut term,
            &[&format!("Selected  {id}"), "F6  Open read-only"],
            &["PRIVATE_"],
        );
        term.send(b"\x1b[17~");
        screen.check(&mut term, &[label], &[other, "Selected  "]);
        term.shutdown();
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_"));
    }
}
