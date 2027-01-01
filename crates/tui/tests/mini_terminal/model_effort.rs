use super::*;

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

#[test]
fn model_picker_input_filters_preview_document_limits_before_switching_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut command, id) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let path = dir.join("models.toml");
        let mut catalog = fs::read_to_string(&path).unwrap();
        catalog.push_str(
            r#"
input_media={images=[], pdf="native"}
[[models]]
id="compact"
provider="anthropic"
context_window=100000
max_output=8000
input_cost_per_mtok=1.0
output_cost_per_mtok=2.0
input_media={images=["image/jpeg"],pdf="unsupported"}
[[models]]
id="scan"
provider="anthropic"
context_window=180000
max_output=8000
supports_thinking=true
reasoning_efforts=["low","high"]
input_cost_per_mtok=1.0
output_cost_per_mtok=2.0
input_media={images=["image/png"],pdf="gateway"}
"#,
        );
        fs::write(path, catalog).unwrap();
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        let pdf = paths.workspace_root.join("private-note.pdf");
        fs::write(&pdf, b"%PDF-1.7\nHIDDEN_PAYLOAD\n%%EOF").unwrap();
        term.send(b"/attach private-note.pdf\r");
        screen.wait(&mut term, &["1 staged", "1 private-note.pdf"]);
        fs::remove_file(pdf).unwrap();
        term.send(b"UNSENT_NOTE\x18m");
        screen.wait(
            &mut term,
            &[
                "switch model · current fixture",
                "Native PDF",
                "is:image",
                "is:free",
            ],
        );
        term.send(b"\x1b[B");
        screen.wait(&mut term, &["Staged PDF unsupported", "JPEG"]);
        term.send(b"is:pdf is:image high");
        screen.check(
            &mut term,
            &[
                "› is:pdf is:image high▌",
                "Enter Apply anthropic/scan · High",
                "PDF parsing may cost extra",
                "PDF via gateway · PNG",
            ],
            &["Staged PDF unsupported", "HIDDEN_PAYLOAD"],
        );
        term.send(b"\x1b[C");
        screen.wait(
            &mut term,
            &["Reasoning effort", "PDF parsing may cost extra"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["Enter Apply anthropic/scan · High"],
            &["Reasoning effort"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["[PDF 1]UNSENT_NOTE"],
            &["switch model · current"],
        );
        term.send(b"\x18m");
        screen.wait(&mut term, &["switch model · current fixture"]);
        term.send(b"is:free");
        screen.wait(&mut term, &["› is:free▌", "No matching models"]);
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["[PDF 1]UNSENT_NOTE"],
            &["switch model · current"],
        );
        term.shutdown();
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "fixture");
        assert_eq!(db.load_messages(id).unwrap(), before);
        let public = Pty::primary(&term.bytes);
        for private in [
            "UNSENT_NOTE",
            "private-note.pdf",
            "PDF parsing may cost extra",
            "HIDDEN_PAYLOAD",
            "is:pdf",
        ] {
            assert!(!public.contains(private), "{mode}");
        }
    }
}

#[test]
fn model_older_versions_expand_on_fresh_keyboard_and_pointer_choices_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let (mut command, id) =
            Pty::session_fixture(path, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let file = path.join("models.toml");
        let mut catalog = fs::read_to_string(&file).unwrap();
        for (id, month) in [("granite-old", 1), ("granite-mid", 2), ("granite-new", 3)] {
            catalog.push_str(&format!(
                r#"
[[models]]
id="{id}"
provider="anthropic"
context_window=180000
max_output=16384
release={{name="Granite {month} Flash", released="2026-{month:02}-01", family="granite"}}
"#
            ));
        }
        fs::write(file, catalog).unwrap();
        let paths =
            ConfigPaths::from_roots(path.join("config"), path.join("data"), path.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"UNSENT_RELEASE");
        screen.wait(&mut term, &["UNSENT_RELEASE"]);
        for pointer in [false, true] {
            term.send(b"\x18m");
            screen.check(
                &mut term,
                &[
                    "switch model · current fixture",
                    "▌Search models",
                    "granite-new",
                    "+2 more · anthropic",
                ],
                &["granite-mid", "granite-old"],
            );
            if pointer {
                click(&mut term, cell(&screen, "+2 more"));
                screen.wait(
                    &mut term,
                    &["▸ +2 more", "Enter Show older models · or click again"],
                );
                click(&mut term, cell(&screen, "+2 more"));
            } else {
                term.send(b"\x1b[F");
                screen.wait(&mut term, &["▸ +2 more", "Enter Show older models"]);
                // No action aimed at a disclosure may activate a route.
                // The second Enter predates the expanded list.
                term.send(b"\x1b[C\t\x06\x01\r\r");
            }
            screen.check(
                &mut term,
                &[
                    "granite-old",
                    "granite-mid",
                    "granite-new",
                    "switch model · current fixture",
                ],
                &["+2 more", "Enter Show older models"],
            );
            assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "fixture");
            term.send(b"\x1b");
            screen.check(
                &mut term,
                &["UNSENT_RELEASE"],
                &["switch model · current", "granite-mid"],
            );
        }
        term.send(b"\x18m");
        screen.wait(&mut term, &["+2 more · anthropic"]);
        term.send(b"anthropic/granite-old");
        screen.check(
            &mut term,
            &["› anthropic/granite-old▌", "1 match", "granite-old"],
            &["+2 more", "granite-new", "granite-mid"],
        );
        term.send(b"\r");
        screen.wait(
            &mut term,
            &["Model switched to granite-old", "UNSENT_RELEASE"],
        );
        term.shutdown();
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "granite-old");
        assert_eq!(db.load_messages(id).unwrap(), before);
        let primary = Pty::primary(&term.bytes);
        for private in [
            "UNSENT_RELEASE",
            "granite-mid",
            "anthropic/granite-old",
            "Enter Show older models",
        ] {
            assert!(!primary.contains(private), "{mode}");
        }
    }
}

#[test]
fn model_pointer_gestures_in_both_layouts_only_choose_reviewed_rows_and_preserve_unsent_work() {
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

#[test]
fn model_gateway_picker_requires_a_fresh_key_and_returns_to_the_parent_filter_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let (mut command, id) =
            Pty::session_fixture(dir, "http://127.0.0.1:1", &[mode], None, None, None, None);
        command.args(["-s", &id.to_string()]);
        let paths =
            ConfigPaths::from_roots(dir.join("config"), dir.join("data"), dir.join("project"));
        let db = SqliteRepository::open(database_path(&paths)).unwrap();
        let before = db.load_messages(id).unwrap();
        let models = dir.join("models.toml");
        let original = fs::read(&models).unwrap();
        let project = fs::read(&paths.project_config).unwrap();
        let mut term = Pty::attach(command, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"UNSENT_NOTE\x18m");
        let title = "switch model · current fixture";
        let hint = "F7 Find gateway models";
        screen.wait(&mut term, &[title, hint]);
        term.send(b"fix");
        let filter = "› fix▌";
        screen.wait(&mut term, &[title, hint, filter]);
        let refusal = "Public models are unavailable";
        term.send(b"\x1b[18~\r");
        screen.check(
            &mut term,
            &["› OpenRouter", "No key or chat content", "Enter Fetch"],
            &[refusal, "Fetching public"],
        );
        term.send(b"\x1b[B");
        screen.check(
            &mut term,
            &["› Vercel", "ai-gateway.vercel.sh"],
            &[refusal, "Fetching public"],
        );
        // The only fixture provider is Anthropic. The external model
        // catalog must fail closed before attempting any remote request.
        term.send(b"\r");
        screen.check(&mut term, &[refusal, "› Vercel"], &["Fetching public"]);
        term.send(b"\x03\r");
        screen.check(&mut term, &[title, hint, filter], &["Enter Fetch", refusal]);
        term.send(b"\x1b[18~");
        screen.check(
            &mut term,
            &["Enter Fetch", "No key or chat content"],
            &[refusal],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &[title, hint, filter], &["Enter Fetch", refusal]);
        term.send(b"\x1b");
        screen.check(&mut term, &["UNSENT_NOTE"], &[title, hint]);
        term.shutdown();
        assert_eq!(db.get_session(id).unwrap().unwrap().model_id, "fixture");
        assert_eq!(db.load_messages(id).unwrap(), before);
        assert_eq!(fs::read(&paths.project_config).unwrap(), project);
        assert_eq!(fs::read(&models).unwrap(), original);
        assert!(!paths.user_model_catalog().exists());
        let public = Pty::primary(&term.bytes);
        for hidden in ["UNSENT_NOTE", "ai-gateway.vercel.sh", "OpenRouter", refusal] {
            assert!(!public.contains(hidden), "{mode}");
        }
    }
}
