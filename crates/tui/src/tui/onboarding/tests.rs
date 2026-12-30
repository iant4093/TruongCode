use super::*;
use crossterm::event::KeyEvent;
use opencode_integrations::config::ConfigLoader;
use ratatui::{backend::TestBackend, Terminal};
use std::path::Path;
use tempfile::TempDir;

const KEY: &str = "synthetic-setup-key.44898";
const SAVED: &str = "previous-local-key.18482";

struct Lab {
    root: TempDir,
    loaded: LoadedConfig,
}

impl Lab {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("project");
        fs::create_dir(&dir).unwrap();
        let dir = runtime::canonicalize_workspace(&dir).unwrap();
        let catalog = root.path().join("models.toml");
        let mut data = String::new();
        for (provider, ids) in [
            ("first", &["small", "default-model"][..]),
            ("other", &["second", "third"][..]),
        ] {
            data.push_str(&format!("\n[[providers]]\nid='{provider}'\nkind='openai_compat'\nbase_url='https://{provider}.example.test/v1'\napi_key_env='TEST_TRUONGCODE_ONBOARDING_{}'\n", provider.to_ascii_uppercase()));
            for id in ids {
                data.push_str(&format!("\n[[models]]\nid='{id}'\nprovider='{provider}'\ncontext_window=8000\nmax_output=1000\ninput_cost_per_mtok=2.0\noutput_cost_per_mtok=3.0\n"));
            }
        }
        fs::write(&catalog, data).unwrap();
        let paths =
            ConfigPaths::from_roots(root.path().join("cfg"), root.path().join("data"), &dir)
                .with_model_catalog(catalog);
        fs::write(&paths.project_config, "default_model='default-model'\n").unwrap();
        let loaded = ConfigLoader::new(paths).load().unwrap();
        Self { root, loaded }
    }

    fn unconfigured(original: Option<&str>) -> Self {
        let mut lab = Self::new();
        let paths = lab.loaded.paths.clone();
        fs::write(&paths.project_config, "# Keep project settings\n").unwrap();
        if let Some(original) = original {
            fs::create_dir_all(&paths.global_config_dir).unwrap();
            fs::write(&paths.global_config, original).unwrap();
        }
        lab.loaded = ConfigLoader::new(paths).load().unwrap();
        lab
    }

    fn setup(&self, alternatives: bool) -> Setup {
        Setup::new(
            &self.loaded,
            Some("default-model"),
            Launch {
                alternatives,
                ..Launch::default()
            },
        )
        .unwrap()
    }

    fn confirm(&self) -> Setup {
        let mut setup = self.setup(false);
        assert!(draw(&mut setup).contains("Enter Continue"));
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
        setup.input(Event::Paste(KEY.to_owned()));
        assert!(draw(&mut setup).contains("Enter Save and start"));
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Start);
        setup
    }

    fn catalog(&self) -> &Path {
        self.loaded.paths.model_catalog.as_deref().unwrap()
    }
}

fn draw_size(setup: &mut Setup, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| setup.draw(frame)).unwrap();
    let text: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    for private in [KEY, SAVED] {
        assert!(!text.contains(private) && !format!("{:?}", setup.form).contains(private));
    }
    text
}

fn draw(setup: &mut Setup) -> String {
    draw_size(setup, 105, 40)
}

fn key(setup: &mut Setup, code: KeyCode) -> Step {
    setup.input(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
}

#[test]
fn reviewed_new_route_saves_only_the_selected_key_and_never_writes_config_or_history() {
    let lab = Lab::new();
    let paths = &lab.loaded.paths;
    let before = fs::read(&paths.project_config).unwrap();
    let mut setup = lab.setup(true);
    let picker = draw(&mut setup);
    assert!(picker.contains("default-model") && picker.contains("https://first.example.test"));
    assert!(picker.contains("← → Model") && picker.contains("↑ ↓ Provider"));
    assert_eq!(key(&mut setup, KeyCode::Right), Step::Redraw);
    assert!(draw(&mut setup).contains("Model · small"));
    key(&mut setup, KeyCode::Down);
    assert!(draw(&mut setup).contains("Model · second"));
    key(&mut setup, KeyCode::Left);
    assert!(draw(&mut setup).contains("Model · third"));
    key(&mut setup, KeyCode::Enter);
    setup.input(Event::Paste(KEY.to_owned()));
    key(&mut setup, KeyCode::Up);
    let confirm = draw(&mut setup);
    assert!(confirm.contains("Provider other") && confirm.contains("https://other.example.test"));
    assert!(confirm.contains("•••") && !confirm.contains("/reload"));
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Start);
    assert_eq!(setup.finish(&lab.loaded, paths, || true).unwrap(), "third");
    assert_eq!(
        paths
            .auth_store()
            .stored_api_key("other")
            .unwrap()
            .as_deref(),
        Some(KEY)
    );
    assert!(paths
        .auth_store()
        .stored_api_key("first")
        .unwrap()
        .is_none());
    assert_eq!(fs::read(&paths.project_config).unwrap(), before);
    assert!(!paths.global_config.exists() && !runtime::database_path(paths).exists());
}

#[test]
fn pinned_launch_warns_before_continuing_and_rejects_hidden_or_interrupted_pastes() {
    let lab = Lab::new();
    for cancel in [
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    ] {
        let mut setup = lab.setup(false);
        setup.launch.prompt = true;
        setup.launch.automatic = true;
        for code in [KeyCode::Down, KeyCode::Right] {
            key(&mut setup, code);
        }
        let prompt = draw(&mut setup);
        assert!(prompt.contains("startup prompt") && prompt.contains("Automatic approval"));
        assert!(prompt.contains("default-model") && !prompt.contains("other"));
        setup.input(Event::Paste(KEY.to_owned()));
        assert!(setup.form.mask().is_empty());
        key(&mut setup, KeyCode::Enter);
        for raw in [format!("{KEY}\n/exit"), format!("{KEY}\x1b[201~")] {
            setup.input(Event::Paste(raw));
            assert!(draw(&mut setup).contains("one line"));
            assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
            assert!(setup.form.mask().is_empty());
        }
        setup.input(Event::Paste(KEY.to_owned()));
        draw_size(&mut setup, 21, 8);
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
        assert!(draw(&mut setup).contains("••••"));
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            let mut event = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            event.kind = kind;
            assert_eq!(setup.input(Event::Key(event)), Step::Redraw);
        }
        assert_eq!(setup.input(Event::Key(cancel)), Step::Cancel);
        assert!(!lab.loaded.paths.auth_file.exists());
    }
}

#[tokio::test]
async fn existing_key_skips_onboarding_and_alternate_routes_start_without_replacement() {
    let lab = Lab::new();
    let paths = &lab.loaded.paths;
    paths.auth_store().save_api_key("other", SAVED).unwrap();
    let ready = prepare(&lab.loaded, Some("second".to_owned()), Launch::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ready.model, "second");
    assert!(ready.terminal.is_none());
    let original = fs::read(&paths.auth_file).unwrap();
    let mut setup = lab.setup(true);
    draw(&mut setup);
    key(&mut setup, KeyCode::Down);
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
    let label = draw(&mut setup);
    assert!(label.contains("Enter Start chat") && label.contains("Model · second"));
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Start);
    assert_eq!(setup.finish(&lab.loaded, paths, || true).unwrap(), "second");
    assert_eq!(fs::read(&paths.auth_file).unwrap(), original);
}

#[test]
fn stale_workspace_auth_source_or_model_does_not_commit() {
    for change in ["workspace", "model", "provider", "auth", "saved", "source"] {
        let lab = Lab::new();
        let setup = lab.confirm();
        let mut current = lab.loaded.paths.clone();
        match change {
            "workspace" => {
                fs::rename(&current.workspace_root, lab.root.path().join("old")).unwrap();
                fs::create_dir(&current.workspace_root).unwrap();
            }
            "model" | "provider" => {
                let original = fs::read_to_string(lab.catalog()).unwrap();
                let updated = if change == "model" {
                    original.replace("default-model", "other-model")
                } else {
                    original.replace("first.example.test", "changed.example.test")
                };
                fs::write(lab.catalog(), updated).unwrap();
            }
            "auth" => current.auth_file = lab.root.path().join("other.toml"),
            "saved" => current.auth_store().save_api_key("first", SAVED).unwrap(),
            _ => {
                let alternate = lab.root.path().join("catalog.toml");
                fs::copy(lab.catalog(), &alternate).unwrap();
                current.model_catalog = Some(alternate);
            }
        }
        assert!(
            setup.finish(&lab.loaded, &current, || true).is_err(),
            "{change}"
        );
        let expected = (change == "saved").then_some(SAVED);
        assert_eq!(
            current
                .auth_store()
                .stored_api_key("first")
                .unwrap()
                .as_deref(),
            expected
        );
        assert_eq!(
            lab.loaded
                .paths
                .auth_store()
                .stored_api_key("first")
                .unwrap()
                .as_deref(),
            expected
        );
    }
}

#[cfg(unix)]
#[test]
fn symlink_retarget_cannot_redirect_the_same_catalog_or_auth_store() {
    use std::os::unix::fs::symlink;
    for change in ["source", "auth"] {
        let lab = Lab::new();
        let setup = lab.confirm();
        let alternate = lab.root.path().join("alternate");
        if change == "source" {
            fs::rename(lab.catalog(), &alternate).unwrap();
            symlink(&alternate, lab.catalog()).unwrap();
        } else {
            fs::create_dir(&alternate).unwrap();
            symlink(&alternate, lab.root.path().join("data")).unwrap();
        }
        assert!(setup
            .finish(&lab.loaded, &lab.loaded.paths, || true)
            .is_err());
        assert!(!lab.loaded.paths.auth_file.exists());
    }
}

#[tokio::test]
async fn project_catalog_or_insecure_origin_fails_before_opening_terminal() {
    for project in [true, false] {
        let lab = Lab::new();
        let mut paths = lab.loaded.paths.clone();
        if project {
            let local = paths.workspace_root.join("models.toml");
            fs::copy(lab.catalog(), &local).unwrap();
            paths.model_catalog = Some(local);
        } else {
            let original = fs::read_to_string(lab.catalog()).unwrap();
            fs::write(
                lab.catalog(),
                original.replace("https://first", "http://first"),
            )
            .unwrap();
        }
        let loaded = ConfigLoader::new(paths.clone()).load().unwrap();
        let result = prepare(&loaded, Some("default-model".to_owned()), Launch::default()).await;
        assert!(matches!(result, Err(CliError::Message(_))));
        assert!(!paths.auth_file.exists());
    }
}

#[test]
fn fresh_install_requires_deliberate_opt_in_to_write_a_global_default() {
    for remember in [false, true] {
        let lab = Lab::unconfigured(None);
        let paths = &lab.loaded.paths;
        let mut setup = Setup::new(&lab.loaded, None, Launch::default()).unwrap();
        let first = draw(&mut setup);
        assert!(
            first.contains("Model · small") && first.contains("Tab Remember as global default")
        );
        key(&mut setup, KeyCode::Tab);
        let save = draw(&mut setup);
        assert!(save.contains("Save global default") && save.contains("config.toml"));
        if !remember {
            key(&mut setup, KeyCode::Tab);
            assert!(!draw(&mut setup).contains("Save global default"));
        }
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
        setup.input(Event::Paste(KEY.to_owned()));
        let view = draw(&mut setup);
        assert_eq!(view.contains("Save global default"), remember);
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Start);
        assert_eq!(setup.finish(&lab.loaded, paths, || true).unwrap(), "small");
        assert_eq!(
            paths
                .auth_store()
                .stored_api_key("first")
                .unwrap()
                .as_deref(),
            Some(KEY)
        );
        assert_eq!(paths.global_config.exists(), remember);
        let updated = ConfigLoader::new(paths.clone()).load().unwrap();
        assert_eq!(
            updated.config.default_model.as_deref(),
            remember.then_some("small")
        );
        assert_eq!(
            fs::read_to_string(&paths.project_config).unwrap(),
            "# Keep project settings\n"
        );
    }
}

#[test]
fn unconfigured_mode_prefers_connected_accounts_and_preserves_comments_and_permissions() {
    let original = "# Existing settings\r\n[permissions]\r\nread = 'ask' # retain this\r\n";
    let lab = Lab::unconfigured(Some(original));
    let paths = &lab.loaded.paths;
    paths.auth_store().save_api_key("other", SAVED).unwrap();
    let mut setup = Setup::new(&lab.loaded, None, Launch::default()).unwrap();
    let first = draw(&mut setup);
    assert!(first.contains("Model · second") && first.contains("Enter Start chat"));
    key(&mut setup, KeyCode::Right);
    draw(&mut setup);
    key(&mut setup, KeyCode::Tab);
    assert!(draw(&mut setup).contains("Enter Save and start"));
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Start);
    assert_eq!(setup.finish(&lab.loaded, paths, || true).unwrap(), "third");
    assert_eq!(
        paths
            .auth_store()
            .stored_api_key("other")
            .unwrap()
            .as_deref(),
        Some(SAVED)
    );
    let saved = fs::read_to_string(&paths.global_config).unwrap();
    assert!(saved.starts_with("default_model = ") && saved.ends_with(&format!("\r\n{original}")));
    let updated = ConfigLoader::new(paths.clone()).load().unwrap();
    assert_eq!(updated.config.default_model.as_deref(), Some("third"));
    let mut explicit = lab.setup(false);
    assert!(!draw(&mut explicit).contains("Remember as global default"));
}

#[test]
fn config_appearing_or_changing_during_review_rejects_save_before_either_write() {
    for original in [None, Some("# original\n")] {
        let lab = Lab::unconfigured(original);
        let paths = &lab.loaded.paths;
        let mut setup = Setup::new(&lab.loaded, None, Launch::default()).unwrap();
        draw(&mut setup);
        key(&mut setup, KeyCode::Tab);
        draw(&mut setup);
        key(&mut setup, KeyCode::Enter);
        setup.input(Event::Paste(KEY.to_owned()));
        draw(&mut setup);
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Start);
        let concurrent = "# Concurrent change\ndefault_model = 'second'\n";
        fs::create_dir_all(&paths.global_config_dir).unwrap();
        fs::write(&paths.global_config, concurrent).unwrap();
        assert!(setup.finish(&lab.loaded, paths, || true).is_err());
        assert_eq!(
            fs::read_to_string(&paths.global_config).unwrap(),
            concurrent
        );
        assert!(!paths.auth_file.exists());
    }
}

#[test]
fn abandoned_or_concurrent_setup_cannot_publish_a_staged_default() {
    use super::default_model::Offer;
    let lab = Lab::unconfigured(None);
    let paths = &lab.loaded.paths;
    let mut offer = Offer::review(paths).unwrap();
    offer.enabled = true;
    let staged = offer.stage(&lab.loaded, "small").unwrap();
    assert!(offer.stage(&lab.loaded, "second").is_err());
    assert!(!paths.global_config.exists());
    drop(staged);
    assert!(!paths.global_config.exists());
    let staged = offer.stage(&lab.loaded, "small").unwrap();
    fs::write(&paths.global_config, "# concurrent edit\n").unwrap();
    assert!(staged.commit(false).is_err());
    assert_eq!(
        fs::read_to_string(&paths.global_config).unwrap(),
        "# concurrent edit\n"
    );
}

#[test]
fn monochrome_startup_retains_provider_focus_and_masked_entry() {
    let lab = Lab::new();
    let mut setup = lab.setup(true);
    setup.launch.colors.choice = Some(crate::tui::theme::ColorMode::Never);
    let mut terminal = Terminal::new(TestBackend::new(104, 38)).unwrap();
    terminal.draw(|frame| setup.draw(frame)).unwrap();
    let cells = terminal.backend().buffer().content();
    assert!(cells
        .iter()
        .all(|cell| cell.bg == ratatui::style::Color::Reset
            && cell.fg == ratatui::style::Color::Reset));
    assert!(cells
        .iter()
        .any(|cell| cell.modifier.contains(ratatui::style::Modifier::BOLD)));
    assert!(draw(&mut setup).contains("Enter Continue"));
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
    setup.input(Event::Paste(KEY.to_owned()));
    let shown = draw(&mut setup);
    assert!(shown.contains("Enter Save and start"));
    assert!(!shown.contains(KEY));
}

#[test]
fn environment_only_setup_never_accepts_a_key_and_keeps_other_providers_available() {
    let mut lab = Lab::new();
    let source = fs::read_to_string(lab.catalog())
        .unwrap()
        .replace("id='first'\nkind=", "id='first'\nenv_only=true\nkind=");
    fs::write(lab.catalog(), source).unwrap();
    lab.loaded = ConfigLoader::new(lab.loaded.paths.clone()).load().unwrap();
    let paths = &lab.loaded.paths;
    paths
        .auth_store()
        .save_profile("first", "former", SAVED)
        .unwrap();
    let before = fs::read(&paths.auth_file).unwrap();
    let mut setup = lab.setup(true);
    for width in [68, 104] {
        let frame = draw_size(&mut setup, width, 29);
        assert!(
            frame.contains("Environment only") && !frame.contains("Enter Continue"),
            "{frame}"
        );
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
        setup.input(Event::Paste(KEY.into()));
        assert!(!setup.form.entering_value && setup.form.ticket.is_none());
        assert!(setup.form.mask().is_empty());
    }
    assert_eq!(key(&mut setup, KeyCode::Down), Step::Redraw);
    assert!(draw(&mut setup).contains("Enter Continue"));
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
    assert!(setup.form.entering_value);
    assert_eq!(key(&mut setup, KeyCode::Esc), Step::Cancel);
    // Even an obsolete ready ticket cannot turn this into a local login.
    let mut stale = lab.setup(false);
    stale.form.entering_value = true;
    stale.form.edit(KEY);
    stale.form.visible = true;
    stale.form.ticket = Some(uuid::Uuid::new_v4());
    assert!(stale.finish(&lab.loaded, paths, || true).is_err());
    assert_eq!(fs::read(&paths.auth_file).unwrap(), before);
}

#[test]
fn setup_needs_focus_and_a_current_frame_at_the_write_boundary() {
    let lab = Lab::new();
    let paths = &lab.loaded.paths;
    let mut setup = lab.setup(true);
    draw(&mut setup);
    key(&mut setup, KeyCode::Enter);
    setup.input(Event::Paste(KEY.to_owned()));
    draw(&mut setup);
    for event in [Event::FocusLost, Event::Resize(120, 30)] {
        assert_eq!(setup.input(event), Step::Redraw);
        draw(&mut setup);
        assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
        setup.input(Event::Paste(SAVED.to_owned()));
        key(&mut setup, KeyCode::Backspace);
    }
    assert_eq!(setup.input(Event::FocusGained), Step::Redraw);
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Redraw);
    draw(&mut setup);
    assert_eq!(setup.form.validated_value().unwrap(), KEY);
    assert_eq!(key(&mut setup, KeyCode::Enter), Step::Start);
    assert!(setup.finish(&lab.loaded, paths, || false).is_err());
    assert!(!paths.auth_file.exists() && !paths.global_config.exists());
}
