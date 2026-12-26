use super::*;

fn choose(term: &mut Pty, screen: &mut WorkbenchScreen, query: &str, title: &str, key: &str) {
    term.send(b"\x10");
    screen.wait(term, &["Commands ·", "Switch session"]);
    term.send(query.as_bytes());
    screen.wait(term, &[&format!("{query}▌"), title, key]);
    term.send(b"\r");
}

#[test]
fn assistant_palette_switches_model_and_agent_then_cycles_saved_effort_in_both_layouts() {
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
            r#"{"variant.cycle":"f7"}"#,
        )
        .unwrap();
        let agents = paths.workspace_root.join(".opencode/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(
            agents.join("guide.md"),
            "---\ndescription: Example primary\nmode: primary\ntools: read\n---\nPRIVATE_BODY",
        )
        .unwrap();
        let catalog = path.join("models.toml");
        let mut settings = fs::read_to_string(&catalog).unwrap();
        settings.push_str(
            r#"
[[models]]
id="other-model"
provider="anthropic"
context_window=180000
max_output=16384
supports_thinking=true
reasoning_efforts=["low","medium"]
"#,
        );
        fs::write(catalog, settings).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        let draft = "UNSENT_PALETTE";
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(draft.as_bytes());
        screen.wait(&mut term, &[draft]);
        choose(
            &mut term,
            &mut screen,
            "switch model",
            "Choose a model",
            "/model",
        );
        screen.wait(
            &mut term,
            &["switch model · current fixture", "other-model"],
        );
        term.send(b"other");
        screen.wait(&mut term, &["other▌", "other-model"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Model switched to other-model", draft]);

        choose(
            &mut term,
            &mut screen,
            "switch agent",
            "Choose an agent",
            "/agent",
        );
        screen.wait(&mut term, &["agent · current build", "Example primary"]);
        term.send(b"guide");
        screen.wait(&mut term, &["guide▌", "Example primary"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Agent switched to", "guide", draft]);

        choose(
            &mut term,
            &mut screen,
            "variant cycle",
            "Cycle reasoning effort",
            "F7",
        );
        screen.wait(&mut term, &["Reasoning effort · Low", draft]);
        term.send(b"\x1b[18~");
        screen.wait(&mut term, &["Reasoning effort · Medium", draft]);
        choose(
            &mut term,
            &mut screen,
            "status",
            "Show usage and status",
            "/status",
        );
        screen.wait(
            &mut term,
            &["other-model · effort Medium", "build · guide", draft],
        );
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for private in [
            draft,
            "other-model",
            "guide",
            "variant cycle",
            "Reasoning effort",
        ] {
            assert!(!primary.contains(private), "{primary:?}");
        }
        assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_BODY"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.get_session(id).unwrap().unwrap();
        assert_eq!(session.model_id, "other-model");
        assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("guide"));
        assert_eq!(
            db.session_effort(&session, "guide", "other-model").unwrap(),
            Some(Some(opencode_core::ReasoningEffort::Medium))
        );
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
    }
}
