use super::*;

#[test]
fn control_n_and_p_move_only_the_open_agent_list_and_keep_the_unsubmitted_prompt() {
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
            r#"{"keybinds":{"dialog.select.prev":"up,ctrl+p","dialog.select.next":"down,ctrl+n"}}"#,
        )
        .unwrap();
        let agents = path.join("project/.opencode/agents");
        fs::create_dir_all(&agents).unwrap();
        for agent in ["birdalpha", "birdbeta"] {
            fs::write(agents.join(format!("{agent}.md")),
                format!("---\ndescription: Project {agent}\nmode: primary\ntools: read\n---\nPRIVATE_NAVIGATION_RULE")).unwrap();
        }
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        let draft = "DRAFT_BEFORE_NAVIGATION";
        term.send(draft.as_bytes());
        screen.wait(&mut term, &[draft]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands ·", "Switch session"]);
        term.send(b"switch agent");
        screen.wait(&mut term, &["switch agent▌", "Choose an agent"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Search agents", "birdalpha", "birdbeta"]);
        term.send(b"bird");
        screen.wait(&mut term, &["bird▌", "▸ birdalpha"]);
        term.send(b"\x0e");
        screen.check(
            &mut term,
            &["bird▌", "▸ birdbeta", "current build"],
            &["Commands ·", "Ctrl+N new chat here"],
        );
        term.send(b"\x10");
        screen.check(
            &mut term,
            &["bird▌", "▸ birdalpha", "current build"],
            &["Commands ·", "Ctrl+N new chat here"],
        );
        term.send(b"\r");
        screen.wait(&mut term, &["Agent switched to", "birdalpha", draft]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains(draft) && !primary.contains("birdalpha"));
        assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_NAVIGATION_RULE"));
    }
}

#[test]
fn picker_submit_key_keeps_palette_and_draft_separate_from_an_agent_switch() {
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
            r#"{"keybinds":{"dialog.select.submit":"f6"}}"#,
        )
        .unwrap();
        let agents = path.join("project/.opencode/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("sparrow.md"),
            "---\ndescription: Local sparrow\nmode: primary\ntools: read\n---\nPRIVATE_PICK_RULE",
        )
        .unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY", "● ready"]);
        term.send(b"KEPT_PICK_INPUT");
        screen.wait(&mut term, &["KEPT_PICK_INPUT"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands ·", "Switch session"]);
        term.send(b"switch agent");
        screen.wait(&mut term, &["switch agent▌", "Choose an agent"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Search agents", "sparrow"]);
        term.send(b"sparrow\r");
        screen.check(
            &mut term,
            &["sparrow▌", "▸ sparrow", "current build"],
            &["Agent switched to"],
        );
        term.send(b"\x1b[17~");
        screen.check(
            &mut term,
            &["Agent switched to", "sparrow", "KEPT_PICK_INPUT"],
            &["Search agents", "sparrow▌"],
        );
        term.shutdown();
        assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_PICK_RULE"));
        assert!(!Pty::primary(&term.bytes).contains("KEPT_PICK_INPUT"));
    }
}
