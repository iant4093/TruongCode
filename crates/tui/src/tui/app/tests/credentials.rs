use super::*;
use crate::tui::credentials::{Command, Form, Page, Target};
use crossterm::event::KeyEventKind;

mod model_connection;

const VALUE: &str = "in-memory-only_95!∆";
const KEY: &str = "synthetic-api-key_97x";

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 100, 25)
}

fn form(host: &Host) -> &Form {
    let Overlay::Credentials(form) = &host.state.overlay else {
        panic!("expected a local credential prompt");
    };
    form
}

fn assert_local(host: &Host, provider: &MockAnthropic) {
    assert!(host.active_job.is_none());
    assert!(host.state.composer.history().is_empty());
    assert!(host.state.queued().is_none());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    assert!(provider.requests.lock().unwrap().is_empty());
    for value in [VALUE, KEY] {
        assert!(!format!("{:?}", host.state).contains(value));
        assert!(!rendered_screen(&host.state).contains(value));
    }
}

fn confirm(host: &mut Host) -> Effect {
    let view = draw(host);
    assert!(view.contains("Enter Save locally") && !view.contains(VALUE) && !view.contains(KEY));
    let effects = press_key(&mut host.state, KeyCode::Enter);
    assert!(matches!(&effects[..], [Effect::SaveCredentials(_)]));
    let event = effects.into_iter().next().unwrap();
    assert!(!format!("{event:?}").contains(VALUE) && !format!("{event:?}").contains(KEY));
    event
}

#[tokio::test]
async fn connect_uses_catalog_order_and_rotates_only_the_reviewed_active_profile() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let catalog = fixture.paths.model_catalog.as_ref().unwrap();
    let mut content = std::fs::read_to_string(catalog).unwrap();
    content.push_str("\n[[providers]]\nid='second'\nkind='openai_compat'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env='TRUONGCODE_TUI_SECOND_KEY'\n");
    std::fs::write(catalog, content).unwrap();
    fixture.write_workspace_file(
        ".opencode/models.toml",
        "[[providers]]\nid='untrusted'\nbase_url='http://127.0.0.1:2/'",
    );
    let auth = fixture.paths.auth_store();
    auth.save_api_key("second", "first-profile").unwrap();
    auth.save_profile("second", "work", "previous-profile")
        .unwrap();
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/connect").await;
    let picker = draw(&mut host);
    assert!(picker.contains("anthropic") && picker.contains("second"));
    for text in [
        "previous-profile",
        "first-profile",
        "127.0.0.1",
        "untrusted",
    ] {
        assert!(!picker.contains(text));
    }
    host_key_plain(&mut host, KeyCode::Down).await;
    // The selected row must be visible before Enter can target it.
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!form(&host).entering_value);
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let target = draw(&mut host);
    assert!(target.contains("Profile work") && target.contains("Replaces"));
    assert!(target.contains("http://127.0.0.1:1"));
    host.handle_terminal_event(Event::Paste(KEY.to_owned()))
        .await;
    assert!(draw(&mut host).contains("••••"));
    assert_local(&host, &provider);
    let event = confirm(&mut host);
    host.execute_effect(event.clone()).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(auth.stored_api_key("second").unwrap().as_deref(), Some(KEY));
    assert_eq!(
        auth.stored_api_key("anthropic").unwrap().as_deref(),
        Some("tui-test-key")
    );
    let saved = auth.load().unwrap();
    assert_eq!(
        saved.providers["second"].profile_names(),
        ["work", "default"]
    );
    assert_eq!(saved.providers["second"].active_profile(), "work");
    assert_eq!(host.state.model_id, "test-model");
    auth.save_api_key("second", "later").unwrap();
    host.execute_effect(event).await;
    assert_eq!(
        auth.stored_api_key("second").unwrap().as_deref(),
        Some("later")
    );
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn secret_forms_preserve_bytes_show_scope_and_respect_project_precedence() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/secret").await;
    assert!(draw(&mut host).contains("Name ·"));
    host.state.handle_paste("TOKEN=value");
    assert!(draw(&mut host).contains("Enter only the NAME"));
    host.state.handle_paste("DEPLOY_TOKEN");
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let review = draw(&mut host);
    assert!(review.contains("This project") && review.contains("DEPLOY_TOKEN"));
    host_type(&mut host, "  ").await;
    host.state.handle_paste(VALUE);
    host_key_plain(&mut host, KeyCode::Char('x')).await;
    host_key_plain(&mut host, KeyCode::Backspace).await;
    host_key_plain(&mut host, KeyCode::Char(' ')).await;
    assert!(draw(&mut host).contains("••••"));
    assert_local(&host, &provider);
    let event = confirm(&mut host);
    host.execute_effect(event).await;
    let project = format!("  {VALUE} ");
    assert_eq!(
        host.secret_store.resolve(&fixture.workspace).unwrap()["DEPLOY_TOKEN"],
        project
    );
    assert!(host.secret_store.list_global().unwrap().is_empty());

    submit_draft(&mut host, "/secret DEPLOY_TOKEN").await;
    assert!(draw(&mut host).contains("Replace DEPLOY_TOKEN"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    host.state.handle_paste("global-only");
    assert!(draw(&mut host).contains("All projects"));
    let event = confirm(&mut host);
    host.execute_effect(event).await;
    assert_eq!(
        host.secret_store.resolve(&fixture.workspace).unwrap()["DEPLOY_TOKEN"],
        project
    );
    assert_eq!(
        host.secret_store.resolve(&fixture.state_root).unwrap()["DEPLOY_TOKEN"],
        "global-only"
    );
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn setup_never_expands_an_alias_or_sends_trailing_arguments_to_a_provider() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_command("connect", "A project command");
    fixture.write_command("secret", "Another project command");
    fixture.write_command("alias", "/secret DEPLOY_TOKEN $ARGUMENTS");
    let mut host = test_host(&fixture).await;
    for name in ["connect", "secret"] {
        let matches = host
            .state
            .commands
            .iter()
            .filter(|row| row.name == name)
            .collect::<Vec<_>>();
        assert!(matches.len() == 1 && matches[0].is_builtin());
    }
    for raw in [
        format!("  /CoNnEcT {KEY}"),
        format!("/secret DEPLOY_TOKEN={VALUE}"),
        format!("/secret DEPLOY_TOKEN {KEY}"),
        format!("/secret\n{VALUE}"),
        format!("/connect={KEY}"),
        format!("/secret bad {VALUE}"),
    ] {
        host.handle_terminal_event(Event::Paste(raw.clone())).await;
        assert!(host.state.composer.is_empty());
        assert_local(&host, &provider);
        host_key_plain(&mut host, KeyCode::Enter).await;
        host.submit_initial(&raw).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    }
    submit_draft(&mut host, &format!("/secret DEPLOY_TOKEN {VALUE}")).await;
    assert!(host.state.composer.is_empty());
    submit_draft(&mut host, "/alias test").await;
    assert_eq!(host.state.composer.text(), "/alias test");
    assert_local(&host, &provider);
    assert!(host
        .secret_store
        .list(&fixture.workspace)
        .unwrap()
        .is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn docked_chat_masked_form_cannot_save_when_the_review_is_clipped() {
    use crate::tui::terminal_pane::Panel;
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    let mut host = test_host(&fixture).await;
    let name = "X".repeat(60);
    submit_draft(&mut host, &format!("/secret {name}")).await;
    host.state.handle_paste(VALUE);
    let height = (12..=25)
        .find(|h| fork_picker::draw(&mut host, 112, *h).contains("Enter Save locally"))
        .unwrap();
    let (dock, _receiver) = Panel::docked_fixture();
    host.state.terminals = dock;
    let split = fork_picker::draw(&mut host, 112, height);
    assert!(
        split.contains("Enlarge window") && !form(&host).visible,
        "{split}"
    );
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(form(&host).ticket.is_none());
    let grown = fork_picker::draw(&mut host, 112, 30);
    assert!(grown.contains("Enter Save locally") && !grown.contains(VALUE));
    assert!(form(&host).visible);
    assert!(host.state.terminals.shutdown().await);
    let full = fork_picker::draw(&mut host, 112, height);
    assert!(full.contains(&name) && !full.contains(VALUE));
    assert!(form(&host).visible);
    host_key_plain(&mut host, KeyCode::Esc).await;
}

#[tokio::test]
async fn palette_preserves_draft_and_handlers_reject_hidden_invalid_or_cancelled_values() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host_type(&mut host, "keep this draft").await;
    host_key_plain(&mut host, KeyCode::Left).await;
    let before = format!("{:?}", host.state.composer);
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("connect");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Connect a provider"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.state.handle_paste(&format!("{KEY}\r\n"));
    assert!(draw(&mut host).contains("one line"));
    host.state.handle_paste(&"x".repeat(16 * 1024 + 1));
    assert!(form(&host).mask().is_empty());
    host.state.handle_paste(KEY);
    fork_picker::draw(&mut host, 20, 7);
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    assert!(!form(&host).visible);
    draw(&mut host);
    let mut repeat = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    repeat.kind = KeyEventKind::Repeat;
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_key(&mut host, KeyCode::Char('x'), KeyModifiers::CONTROL).await;
    assert!(form(&host).entering_value);
    host_key(&mut host, KeyCode::Char('c'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(format!("{:?}", host.state.composer), before);
    assert_eq!(
        fixture
            .paths
            .auth_store()
            .stored_api_key("anthropic")
            .unwrap()
            .as_deref(),
        Some("tui-test-key")
    );
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn stale_chat_busy_workspace_or_changed_catalog_cannot_commit_a_form() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    for reason in ["session", "workspace", "busy", "worker"] {
        submit_draft(&mut host, "/secret SERVICE").await;
        host.state.handle_paste(VALUE);
        let effect = confirm(&mut host);
        let root = host.state.workspace_root.clone();
        match reason {
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root = fixture.state_root.clone(),
            "busy" => host.state.busy = true,
            _ => host.state.worker_parent = Some(Uuid::new_v4()),
        }
        host.execute_effect(effect).await;
        assert!(host.state.overlay.is_none());
        assert!(host
            .secret_store
            .list(&fixture.workspace)
            .unwrap()
            .is_empty());
        host.state.session_id = Some(host.session_id);
        host.state.workspace_root = root;
        host.state.worker_parent = None;
        host.state.busy = false;
    }
    host.state.busy = true;
    host.execute_effect(Effect::OpenCredentials {
        session: host.session_id,
        command: Command::Connect,
    })
    .await;
    assert!(host.state.overlay.is_none());
    host.state.busy = false;
    submit_draft(&mut host, "/connect").await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.state.handle_paste(KEY);
    let event = confirm(&mut host);
    let file = fixture.paths.model_catalog.as_ref().unwrap();
    let original = std::fs::read_to_string(file).unwrap();
    std::fs::write(
        file,
        original.replace(&provider.base_url, "http://127.0.0.1:1"),
    )
    .unwrap();
    host.execute_effect(event).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(
        fixture
            .paths
            .auth_store()
            .stored_api_key("anthropic")
            .unwrap()
            .as_deref(),
        Some("tui-test-key")
    );
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn connect_rejects_project_catalog_and_symlinks_into_the_project() {
    let provider = MockAnthropic::start().await;
    let mut fixture = TuiFixture::new(&provider.base_url);
    let global = fixture.paths.model_catalog.clone().unwrap();
    let project = fixture.workspace.join("models.toml");
    std::fs::copy(&global, &project).unwrap();
    fixture.paths.model_catalog = Some(project.clone());
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/connect").await;
    assert!(host.state.overlay.is_none());
    assert!(draw(&mut host).contains("outside the project"));
    #[cfg(unix)]
    {
        std::fs::remove_file(&global).unwrap();
        std::os::unix::fs::symlink(&project, &global).unwrap();
        host.runtime.loaded.paths.model_catalog = Some(global);
        submit_draft(&mut host, "/connect").await;
        assert!(host.state.overlay.is_none());
    }
    assert_local(&host, &provider);
    provider.shutdown();
}

async fn review_switch(host: &mut Host) {
    assert!(draw(host).contains("P Profiles"));
    host_key_plain(host, KeyCode::Char('p')).await;
    let status = draw(host);
    assert!(status.contains("Saved profiles") && status.contains("work · active"));
    assert!(status.contains("default") && !status.contains(KEY));
    // The current account cannot be switched to itself.
    host_key_plain(host, KeyCode::Enter).await;
    assert!(form(host).reviewed_profile().is_none());
    host_key_plain(host, KeyCode::Down).await;
    draw(host);
    host_key_plain(host, KeyCode::Enter).await;
    // A second Enter in the same input batch cannot confirm an unseen switch.
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    let review = draw(host);
    for text in [
        "Switch saved profile?",
        "Current · work",
        "Switch to · default",
        "all projects",
        "/reload",
    ] {
        assert!(review.contains(text), "missing {text}");
    }
    assert!(!review.contains(KEY) && !review.contains("tui-test-key"));
    assert_eq!(form(host).reviewed_profile(), Some("default"));
}

fn switch_ticket(host: &mut Host) -> Effect {
    let effects = press_key(&mut host.state, KeyCode::Enter);
    assert!(matches!(effects.as_slice(), [Effect::SaveCredentials(_)]));
    effects.into_iter().next().unwrap()
}

#[tokio::test]
async fn reviewed_profile_switch_discovers_models_without_changing_the_chat_or_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    store.save_profile("anthropic", "work", KEY).unwrap();
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let original = host
        .runtime
        .repository
        .get_session(session)
        .unwrap()
        .unwrap();
    host_type(&mut host, "preserve cursor and draft").await;
    host_key_plain(&mut host, KeyCode::Left).await;
    let draft = format!("{:?}", host.state.composer);
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("connect");
    host_key_plain(&mut host, KeyCode::Enter).await;
    review_switch(&mut host).await;
    let review = draw(&mut host);
    assert!(review.contains(&provider.base_url));
    fork_picker::draw(&mut host, 20, 7);
    assert!(press_key(&mut host.state, KeyCode::Enter).is_empty());
    draw(&mut host);
    let mut repeated = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    repeated.kind = KeyEventKind::Repeat;
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(draw(&mut host).contains("Saved profiles"));
    assert_eq!(
        store.stored_api_key("anthropic").unwrap().as_deref(),
        Some(KEY)
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    let effect = switch_ticket(&mut host);
    host.execute_effect(effect.clone()).await;
    let found = draw(&mut host);
    for text in [
        "Available models",
        "Saved profile switched",
        "test-model",
        "test-cheap",
        "200000 context",
        "16384 output",
        "M Open in model picker",
    ] {
        assert!(found.contains(text), "missing {text}");
    }
    let saved = store.load().unwrap();
    assert_eq!(
        saved.providers["anthropic"].profile_names(),
        ["default", "work"]
    );
    assert_eq!(saved.providers["anthropic"].api_key, "tui-test-key");
    host.execute_effect(effect).await;
    host_key_plain(&mut host, KeyCode::Down).await;
    let selected = draw(&mut host);
    assert!(selected.contains("100000 context") && selected.contains("8192 output"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.state.handle_paste(KEY);
    assert!(form(&host).mask().is_empty());
    assert!(draw(&mut host).contains("Available models"));
    host_key_plain(&mut host, KeyCode::Char('m')).await;
    let focused = host.state.selected_model().unwrap();
    assert_eq!(focused.id, "test-cheap");
    assert_eq!(focused.provider, "anthropic");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.model_id, "test-model");
    assert_eq!(host.session_id, session);
    assert_eq!(
        host.runtime
            .repository
            .get_session(session)
            .unwrap()
            .unwrap()
            .model_id,
        original.model_id
    );
    assert_eq!(format!("{:?}", host.state.composer), draft);
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn switch_rejects_changed_account_source_destination_or_pending_turn() {
    use opencode_core::{PermissionAction, PermissionRequest};
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    store.save_profile("anthropic", "work", KEY).unwrap();
    let mut host = test_host(&fixture).await;
    let paths = host.runtime.loaded.paths.clone();
    for reason in [
        "same-label",
        "catalog",
        "auth",
        "session",
        "permission",
        "busy",
        "pending",
    ] {
        submit_draft(&mut host, "/connect").await;
        review_switch(&mut host).await;
        let effect = switch_ticket(&mut host);
        match reason {
            "same-label" => {
                store
                    .save_profile("anthropic", "default", "rotated-inactive")
                    .unwrap();
                store.switch_profile("anthropic", "work").unwrap();
            }
            "catalog" => {
                let file = fixture.state_root.join("models.toml");
                std::fs::copy(paths.model_catalog.as_ref().unwrap(), &file).unwrap();
                host.runtime.loaded.paths.model_catalog = Some(file);
            }
            "auth" => {
                let file = fixture.state_root.join("auth.toml");
                std::fs::copy(&paths.auth_file, &file).unwrap();
                host.runtime.loaded.paths.auth_file = file;
                host.runtime.loaded.paths.data_dir = fixture.state_root.clone();
            }
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "pending".into(),
                description: None,
            }),
            "pending" => host.state.followups.begin(host.session_id, 9, false),
            _ => host.state.busy = true,
        }
        host.execute_effect(effect).await;
        assert_eq!(
            store.load().unwrap().providers["anthropic"].active_profile(),
            "work",
            "{reason}"
        );
        if reason == "auth" {
            assert_eq!(
                host.runtime
                    .loaded
                    .paths
                    .auth_store()
                    .load()
                    .unwrap()
                    .providers["anthropic"]
                    .active_profile(),
                "work"
            );
        }
        if reason == "permission" {
            assert!(host.state.pending_permission.is_some());
        }
        host.state.pending_permission = None;
        host.state.session_id = Some(host.session_id);
        host.state.busy = false;
        host.state.followups.pause();
        host.runtime.loaded.paths = paths.clone();
        assert!(host.state.overlay.is_none(), "{reason}");
    }
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn connect_key_discovery_keeps_only_usable_models_for_the_reviewed_provider() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let catalog = fixture.paths.model_catalog.as_ref().unwrap();
    let mut content = std::fs::read_to_string(catalog).unwrap();
    content.push_str("\n[[providers]]\nid='second'\nkind='openai_compat'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env='TRUONGCODE_TUI_SECOND_KEY'\n");
    for (id, p, retired) in [
        ("other-model", "second", false),
        ("old-model", "anthropic", true),
        ("hidden-model-secret", "anthropic", false),
    ] {
        content.push_str(&format!("\n[[models]]\nid='{id}'\nprovider='{p}'\ncontext_window=1400\nmax_output=300\ninput_cost_per_mtok=1.0\noutput_cost_per_mtok=2.0\n"));
        if retired {
            content.push_str("retired_replacement='test-model'\n");
        }
    }
    std::fs::write(catalog, content).unwrap();
    fixture
        .paths
        .auth_store()
        .save_api_key("second", "hidden-model-secret")
        .unwrap();
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/connect").await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.handle_terminal_event(Event::Paste(KEY.into())).await;
    let effect = confirm(&mut host);
    host.execute_effect(effect).await;
    let view = draw(&mut host);
    assert!(view.contains("Available models") && view.contains("Key saved locally"));
    let Some(Page::Models(menu)) = &form(&host).page else {
        panic!("post-connect list")
    };
    assert_eq!(
        menu.models
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["test-model", "test-cheap"]
    );
    assert!(form(&host).mask().is_empty());
    assert!(!view.contains(KEY));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.model_id, "test-model");
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn profile_list_hides_credential_labels_and_disables_environment_overrides() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    store
        .save_profile("anthropic", KEY, "mislabelled-profile")
        .unwrap();
    store.save_profile("anthropic", "work", KEY).unwrap();
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/connect").await;
    let Overlay::Credentials(form) = &mut host.state.overlay else {
        panic!("provider picker")
    };
    let Target::Providers { rows, selected } = &mut form.target else {
        panic!("provider rows")
    };
    assert_eq!(rows[*selected].profiles, ["work", "default"]);
    rows[*selected].environment = true;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Char('p')).await;
    let status = draw(&mut host);
    assert!(status.contains("environment key takes precedence") && !status.contains(KEY));
    host_key_plain(&mut host, KeyCode::Down).await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Saved profiles"));
    assert_eq!(
        store.load().unwrap().providers["anthropic"].active_profile(),
        "work"
    );
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.runtime.loaded.paths.data_dir = fixture.workspace.clone();
    host.runtime.loaded.paths.auth_file = fixture.workspace.join("auth.toml");
    submit_draft(&mut host, "/connect").await;
    assert!(host.state.overlay.is_none());
    assert!(!fixture.workspace.join("auth.toml").exists());
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn environment_only_connection_refuses_profile_and_key_entry_even_with_old_accounts() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let catalog = fixture.paths.model_catalog.as_ref().unwrap();
    let mut content = std::fs::read_to_string(catalog).unwrap();
    content.push_str("\n[[providers]]\nid='no-local'\nkind='openai_compat'\nbase_url='http://127.0.0.1:1/v1'\napi_key_env='TRUONGCODE_NO_LOCAL_TEST'\nenv_only=true\n");
    std::fs::write(catalog, content).unwrap();
    let store = fixture.paths.auth_store();
    store.save_api_key("no-local", KEY).unwrap();
    store
        .save_profile("no-local", "former-account", "former-fixture")
        .unwrap();
    let before = store.load().unwrap();
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/connect").await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Down).await;
    for key in [KeyCode::Enter, KeyCode::Char('p'), KeyCode::Char('P')] {
        let picker = draw(&mut host);
        assert!(
            picker.contains("Environment only")
                && !picker.contains("replace key")
                && !picker.contains("former-account"),
            "{picker}"
        );
        host_key_plain(&mut host, key).await;
        assert!(!form(&host).entering_value);
        assert!(form(&host).page.is_none());
    }
    host.handle_terminal_event(Event::Paste(KEY.to_owned()))
        .await;
    assert!(form(&host).mask().is_empty());
    let Overlay::Credentials(stale) = &mut host.state.overlay else {
        panic!("provider picker")
    };
    stale.entering_value = true;
    stale.edit(KEY);
    stale.visible = true;
    assert!(stale.validated_value().is_err());
    let id = Uuid::new_v4();
    stale.ticket = Some(id);
    host.execute_effect(Effect::SaveCredentials(id)).await;
    assert_eq!(store.load().unwrap(), before);
    assert_local(&host, &provider);
    provider.shutdown();
}
