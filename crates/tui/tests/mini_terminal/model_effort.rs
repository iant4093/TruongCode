use super::*;

#[test]
fn model_pointer_gestures_in_both_layouts_only_choose_reviewed_rows_and_preserve_unsent_work() {
    fn cell(screen: &WorkbenchScreen, target: &str) -> (usize, usize) {
        screen
            .parser
            .screen()
            .rows(0, 120)
            .enumerate()
            .find_map(|(y, line)| {
                let (before, _) = line.split_once(target)?;
                Some((1 + before.chars().count(), 1 + y))
            })
            .unwrap_or_else(|| panic!("missing {target} in {}", screen.parser.screen().contents()))
    }

    fn click(term: &mut Pty, (x, y): (usize, usize)) {
        term.send(format!("\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m\r").as_bytes());
    }

    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let file = path.join("models.toml");
        let mut catalog = fs::read_to_string(&file).unwrap();
        catalog.push_str(
            r#"
[[models]]
id="granite"
provider="anthropic"
context_window=180000
max_output=16384
supports_thinking=true
reasoning_efforts=["low","high"]
"#,
        );
        fs::write(file, catalog).unwrap();
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"UNSENT_POINTER\x18m");
        screen.wait(&mut term, &["switch model · current fixture", "granite"]);
        let (x, y) = cell(&screen, "granite");
        click(&mut term, (x, y));
        screen.wait(&mut term, &["Enter Switch anthropic/granite"]);
        term.send(format!("\x1b[<64;{x};{y}M\r").as_bytes());
        screen.wait(&mut term, &["Enter Switch anthropic/fixture"]);
        term.send(format!("\x1b[<65;{x};{y}M\r").as_bytes());
        screen.wait(&mut term, &["Enter Switch anthropic/granite"]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["Reasoning effort", "▸ Default", "High"]);
        let (x, y) = cell(&screen, "High");
        term.send(format!("\x1b[<65;{x};{y}M\r").as_bytes());
        screen.wait(&mut term, &["▸ Low"]);
        click(&mut term, (x, y));
        screen.wait(&mut term, &["▸ High"]);
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "fixture");
        click(&mut term, (x, y));
        screen.check(
            &mut term,
            &["granite · High reasoning", "UNSENT_POINTER"],
            &["Reasoning effort"],
        );
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "granite");
        term.send(b"\x18m");
        screen.wait(&mut term, &["switch model · current granite", "fixture"]);
        let point = cell(&screen, "fixture");
        click(&mut term, point);
        screen.wait(&mut term, &["Enter Switch anthropic/fixture"]);
        click(&mut term, point);
        screen.check(
            &mut term,
            &["fixture", "UNSENT_POINTER"],
            &["switch model · current granite", "Enter Switch"],
        );
        term.shutdown();
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "fixture");
        assert_eq!(db.load_messages(id).unwrap(), before);
        let public = Pty::primary(&term.bytes);
        for private in ["UNSENT_POINTER", "Enter Switch", "Reasoning effort"] {
            assert!(!public.contains(private), "{mode}");
        }
    }
}

#[test]
fn model_picker_named_effort_needs_an_explicit_visible_choice_and_keeps_the_draft() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let file = path.join("models.toml");
        let mut catalog = fs::read_to_string(&file).unwrap();
        catalog.push_str(
            r#"
[[models]]
id="granite"
provider="anthropic"
context_window=180000
max_output=16384
supports_thinking=true
reasoning_efforts=["low","high"]
"#,
        );
        fs::write(file, catalog).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEEP_UNSENT");
        screen.wait(&mut term, &["KEEP_UNSENT"]);
        term.send(b"\x18m");
        screen.wait(
            &mut term,
            &["switch model · current fixture", "Add an effort like high"],
        );
        let pair = "Enter Apply anthropic/granite · High";
        term.send(b"\x1b[200~anthropic/granite high\x1b[201~\r");
        screen.wait(&mut term, &["anthropic/granite high▌", pair]);
        term.send(b"\x1b[200~\nNEVER_RENDER_THIS\x1b[201~\r");
        screen.check(
            &mut term,
            &["Use one line", "anthropic/granite high▌"],
            &[pair, "NEVER_RENDER_THIS"],
        );
        term.send(b"\x7f");
        screen.wait(&mut term, &[pair]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["Reasoning effort", "▸ High"]);
        term.send(b"\x1b[D");
        screen.check(&mut term, &[pair], &["Reasoning effort"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["granite · High reasoning", "KEEP_UNSENT"],
            &["switch model", "Reasoning effort"],
        );
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in ["NEVER_RENDER_THIS", "KEEP_UNSENT", "anthropic/granite high"] {
            assert!(!primary.contains(hidden));
        }
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let row = db.get_session(id).unwrap().unwrap();
        assert_eq!(row.model_id, "granite");
        assert_eq!(
            db.session_effort(&row, "build", "granite").unwrap(),
            Some(Some(opencode_core::ReasoningEffort::High))
        );
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
    }
}

#[test]
fn model_picker_keeps_conflicting_choices_out_of_both_layouts_after_switching() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let file = path.join("models.toml");
        let mut catalog = fs::read_to_string(&file).unwrap();
        for port in [1, 2] {
            catalog.push_str(&format!("\n[[providers]]\nid='extra'\nkind='anthropic'\nbase_url='http://127.0.0.1:{port}/private'\napi_key_env='PRIVATE_ROUTE_ENV'\n"));
        }
        for (model, provider) in [
            ("hidden-model", "anthropic"),
            ("hidden-model", "anthropic"),
            ("hidden-provider", "extra"),
            ("granite", "anthropic"),
        ] {
            catalog.push_str(&format!("\n[[models]]\nid='{model}'\nprovider='{provider}'\ncontext_window=8192\nmax_output=256\n"));
        }
        fs::write(file, catalog).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        for current in ["fixture", "granite"] {
            term.send(b"\x10");
            screen.wait(&mut term, &["Commands ·", "Switch session"]);
            term.send(b"switch model");
            screen.wait(&mut term, &["switch model▌", "Choose a model"]);
            term.send(b"\r");
            screen.check(
                &mut term,
                &[
                    &format!("switch model · current {current}"),
                    "granite",
                    "fixture",
                ],
                &["hidden-model", "hidden-provider", "PRIVATE_ROUTE_ENV"],
            );
            term.send(b"hidden");
            screen.wait(&mut term, &["hidden▌", "No matching models"]);
            if current == "fixture" {
                term.send(&[0x7f; 6]);
                screen.wait(&mut term, &["Type to filter", "granite"]);
                term.send(b"granite");
                screen.check(
                    &mut term,
                    &["› granite▌", "anthropic"],
                    &["No matching models"],
                );
                term.send(b"\r");
                screen.wait(&mut term, &["Model switched to granite"]);
            } else {
                // The transcript can still be visible behind the picker.
                // Wait for dismissal before sending Ctrl+C, or the terminal
                // can combine it with Escape into one modified key.
                term.send(b"\x1b");
                screen.check(
                    &mut term,
                    &["RECENT_REPLY"],
                    &["switch model · current", "hidden▌", "No matching models"],
                );
            }
        }
        term.shutdown();
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "granite");
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
    }
}

#[test]
fn model_picker_effort_flyout_keeps_the_query_and_unsubmitted_draft_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let catalog = path.join("models.toml");
        let mut text = fs::read_to_string(&catalog).unwrap();
        text.push_str(
            r#"
[[models]]
id="granite"
provider="anthropic"
context_window=180000
max_output=16384
supports_thinking=true
reasoning_efforts=["low","high"]
"#,
        );
        fs::write(catalog, text).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"NEVER_SUBMITTED");
        screen.wait(&mut term, &["NEVER_SUBMITTED"]);
        term.send(b"\x10");
        screen.wait(&mut term, &["Commands ·", "Switch session"]);
        term.send(b"switch model");
        screen.wait(&mut term, &["switch model▌", "Choose a model"]);
        term.send(b"\r");
        screen.wait(&mut term, &["switch model · current fixture", "granite"]);
        term.send(b"gran");
        screen.wait(&mut term, &["gran▌", "→ Effort"]);
        term.send(b"\x1b[C");
        screen.check(
            &mut term,
            &["Reasoning effort", "granite", "▸ Default", "Low", "High"],
            &["Medium", "Max"],
        );
        term.send(b"\x1b[D");
        screen.check(&mut term, &["gran▌", "→ Effort"], &["Reasoning effort"]);
        term.send(b"\x1b[C");
        screen.wait(&mut term, &["Reasoning effort", "▸ Default"]);
        term.send(b"\x1b[A");
        screen.wait(&mut term, &["▸ High", "Enter Apply model and effort"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &["granite · High reasoning", "NEVER_SUBMITTED"],
            &["Reasoning effort"],
        );
        term.shutdown();
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let row = db.get_session(id).unwrap().unwrap();
        assert_eq!(row.model_id, "granite");
        assert_eq!(
            db.session_effort(&row, "build", "granite").unwrap(),
            Some(Some(opencode_core::ReasoningEffort::High))
        );
        assert_eq!(db.load_messages(id).unwrap().len(), 4);
        for marker in ["NEVER_SUBMITTED", "granite", "Reasoning effort"] {
            assert!(!Pty::primary(&term.bytes).contains(marker));
        }
    }
}
