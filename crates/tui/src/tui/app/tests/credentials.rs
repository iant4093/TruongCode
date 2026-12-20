use super::*;
use crate::tui::credentials::{Command, Form};
use crossterm::event::KeyEventKind;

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
