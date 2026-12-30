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

pub(super) fn click_profile(
    term: &mut Pty,
    screen: &WorkbenchScreen,
    label: &str,
    queued_enter: bool,
) {
    let (x, y) = screen
        .parser
        .screen()
        .rows(0, 80)
        .enumerate()
        .find_map(|(y, line)| {
            let (before, _) = line.split_once(label)?;
            Some((before.chars().count() + 1, y + 1))
        })
        .unwrap_or_else(|| panic!("missing {label} in {}", screen.parser.screen().contents()));
    let suffix = if queued_enter { "\r" } else { "" };
    term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m{suffix}").as_bytes());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_pointer_waits_for_the_visible_policy_and_keeps_buffered_enter_out_of_the_next_turn()
{
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let bench = completion_choices::Workbench::new(root.path(), mode).await;
        bench.write(".opencode/agents/guide.md",
            "---\ndescription: Release guide\nmode: primary\ntools: read\n---\nPRIVATE_BODY_GUIDE_POINTER");
        let (mut term, mut screen) = bench.launch();
        let draft = "KEPT_PROFILE_DRAFT";
        term.send(draft.as_bytes());
        screen.wait(&mut term, &[draft]);
        choose(
            &mut term,
            &mut screen,
            "switch agent",
            "Choose an agent",
            "/agent",
        );
        screen.wait(
            &mut term,
            &["agent · current build", "▌Search agents", "Release guide"],
        );
        assert!(screen
            .parser
            .screen()
            .rows(0, 80)
            .any(|line| line.contains("agent · current build") && line.contains("▌Search agents")));
        term.send("\x1b[200~g👩‍💻e\u{301}\x1b[201~".as_bytes());
        screen.wait(&mut term, &["No matching primary agents"]);
        term.send(b"\x7f\x7f");
        screen.wait(&mut term, &["› g▌", "Release guide"]);
        term.send(b"\x15");
        screen.wait(&mut term, &["▌Search agents", "Release guide"]);
        click_profile(&mut term, &screen, "Release guide", true);
        screen.wait(
            &mut term,
            &[
                "▸ guide",
                "Enter or click again to switch",
                "tools: Only: read",
            ],
        );
        assert_eq!(bench.db.get_session_agent(bench.session).unwrap(), None);
        bench.idle();
        click_profile(&mut term, &screen, "▸ guide", true);
        screen.check(
            &mut term,
            &["Agent switched to", "guide", draft],
            &["Search agents", "Enter or click again"],
        );
        assert_eq!(
            bench
                .db
                .get_session_agent(bench.session)
                .unwrap()
                .as_deref(),
            Some("guide")
        );
        bench.idle();
        let body = bench
            .send(
                term,
                screen,
                draft,
                &[
                    draft,
                    "PRIVATE_BODY_GUIDE_POINTER",
                    "Enter or click again to switch",
                ],
            )
            .await;
        assert!(body["system"]
            .to_string()
            .contains("PRIVATE_BODY_GUIDE_POINTER"));
        let tools = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(tools, ["read"]);
    }
}
