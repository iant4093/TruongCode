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

#[test]
fn mini_catalog_names_follow_the_active_route_without_exposing_retired_rows_or_public_status() {
    for mono in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let args: &[&str] = if mono {
            &["mini", "--mono"]
        } else {
            &["mini", "--color=always"]
        };
        let (mut cmd, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", args, None, None, None, None);
        cmd.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        fs::write(
            paths.data_dir.join("tui-keys.json"),
            r#"{"variant.cycle":"f7"}"#,
        )
        .unwrap();
        let catalog = path.join("models.toml");
        let mut models = fs::read_to_string(&catalog).unwrap();
        models.push_str(
            r#"
release={name="Cedar",released="2026-01-03"}
[[models]]
id="alt"
provider="anthropic"
context_window=12000
max_output=2000
supports_thinking=true
reasoning_efforts=["low","medium"]
release={name="Willow",released="2026-01-04"}
[[models]]
id="retired-route"
provider="anthropic"
context_window=12000
max_output=2000
retired_replacement="alt"
release={name="Old Model",released="2025-01-03"}
"#,
        );
        fs::write(catalog, models).unwrap();
        let mut term = Pty::attach_with_size(cmd, false, geometry(30, 70));
        let mut screen = WorkbenchScreen {
            parser: vt100::Parser::new(30.try_into().unwrap(), 70.try_into().unwrap(), 0),
            parsed: 0,
        };
        let sep = if mono { " - " } else { " · " };
        let initial = format!("fixture{sep}Cedar{sep}Anthropic");
        let changed = format!("alt{sep}Willow{sep}Anthropic");
        screen.wait(&mut term, &[&initial, "project", "ready", "RECENT_REPLY"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands", "Switch session"]);
        term.send(b"switch model");
        screen.wait(&mut term, &["Choose a model"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["switch model", "fixture", "alt"],
            &["Old Model", "retired-route"],
        );
        term.send(b"willow");
        screen.check(
            &mut term,
            &["willow", "alt", "2026-01-04"],
            &["Old Model", "retired-route"],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &[&changed, "ready", "project"],
            &[&initial, "switch model"],
        );
        term.resize(16, 38);
        screen
            .parser
            .set_size(16.try_into().unwrap(), 38.try_into().unwrap());
        screen.check(&mut term, &["alt", "ready"], &["Willow", "Anthropic"]);
        term.resize(30, 70);
        screen
            .parser
            .set_size(30.try_into().unwrap(), 70.try_into().unwrap());
        screen.wait(&mut term, &[&changed, "ready", "project"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands", "Switch session"]);
        term.send(b"variant cycle");
        screen.wait(&mut term, &["Cycle reasoning effort"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Reasoning effort", "Low", &changed]);
        term.send(b"\x1bORverbosity");
        screen.wait(&mut term, &["Search settings", "Verbosity", "Medium"]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["Verbosity", "High"]);
        term.send(b"\x1bOR");
        screen.check(
            &mut term,
            &[&changed, "Ask or type /"],
            &["Search settings", "Verbosity"],
        );
        term.shutdown();
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let session = db.get_session(id).unwrap().unwrap();
        assert_eq!(session.model_id, "alt");
        assert_eq!(
            db.session_effort(&session, "build", "alt").unwrap(),
            Some(Some(opencode_core::ReasoningEffort::Low))
        );
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
        let values: serde_json::Value =
            serde_json::from_slice(&fs::read(paths.data_dir.join("tui-view.json")).unwrap())
                .unwrap();
        assert_eq!(values["verbosity"], "high");
        let primary = Pty::primary(&term.bytes);
        for private in ["Willow", "Cedar", "Anthropic", "switch model", "Verbosity"] {
            assert!(!primary.contains(private));
        }
    }
}
