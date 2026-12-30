use super::*;

#[test]
fn worktree_name_suggestions_restore_original_input_and_never_start_a_checkout_in_either_layout() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let command =
            Pty::fixture_command(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        let project = review_repository(dir);
        let paths = ConfigPaths::from_roots(dir.join("config"), dir.join("data"), project.clone());
        let keys = paths.data_dir.join("tui-keys.json");
        let profile = r#"{"keybinds":{"dialog.worktree.generate":"f6","dialog.move_session.new":"f6","dialog.move_session.delete":false}}"#;
        fs::write(&keys, profile).unwrap();
        let list = || {
            let out = Command::new("git")
                .current_dir(&project)
                .env_clear()
                .env("HOME", dir)
                .env("PATH", "/usr/bin:/bin")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["worktree", "list", "--porcelain"])
                .output()
                .unwrap();
            assert!(out.status.success());
            out.stdout
        };
        let before = list();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"/worktrees\r");
        screen.check(
            &mut term,
            &["Git worktrees", "F6 stage", "Ctrl+N create"],
            &["Ctrl+D review removal"],
        );
        term.send(b"\x1b[17~");
        screen.wait(&mut term, &["Name worktree", "F6 Suggest name"]);
        term.send(b"private-name");
        screen.wait(&mut term, &["private-name▌"]);
        term.send(b"\x1b[17~");
        screen.check(
            &mut term,
            &["Name  work-", "Shift+Tab Restore"],
            &["private-name"],
        );
        term.send(b"\x1b[Z");
        screen.check(&mut term, &["private-name▌"], &["Shift+Tab Restore"]);
        term.send(b"\r");
        screen.wait(&mut term, &["First message (new worktree)"]);
        term.send(b"PRIVATE_WORKTREE_DRAFT\t");
        screen.wait(&mut term, &["Name worktree", "private-name▌"]);
        term.send(b"\r");
        screen.wait(
            &mut term,
            &["First message (new worktree)", "PRIVATE_WORKTREE_DRAFT"],
        );
        term.send(b"\x1b");
        screen.wait(&mut term, &["Press Esc again to discard this draft."]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Git worktrees", "F6 stage"],
            &[
                "First message (new worktree)",
                "PRIVATE_WORKTREE_DRAFT",
                "Press Esc again to discard this draft.",
            ],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["RECENT_REPLY"],
            &["Git worktrees", "F6 stage", "PRIVATE_WORKTREE_DRAFT"],
        );
        term.shutdown();
        assert_eq!(before, list());
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        assert!(!Pty::primary(&term.bytes).contains("PRIVATE_WORKTREE_DRAFT"));
    }
}
