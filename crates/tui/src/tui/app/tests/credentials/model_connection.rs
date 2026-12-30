use super::*;

fn add_provider(fixture: &TuiFixture, endpoint: &str) {
    let file = fixture.paths.model_catalog.as_ref().unwrap();
    let mut catalog = std::fs::read_to_string(file).unwrap();
    catalog.push_str(&format!(
        r#"
[[providers]]
id = "second"
kind = "openai_compat"
base_url = "{endpoint}"
api_key_env = "TRUONGCODE_MODEL_CONNECT_TEST_KEY"

[[models]]
id = "test-extra"
provider = "second"
context_window = 8192
max_output = 512
"#
    ));
    std::fs::write(file, catalog).unwrap();
}

async fn connect(host: &mut Host) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('a'),
        KeyModifiers::CONTROL,
    )))
    .await;
}

fn request(host: &mut Host) -> Effect {
    assert!(draw(host).contains("Ctrl+A"));
    let mut effects = host.state.handle_key(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        Instant::now(),
    );
    assert!(matches!(effects.as_slice(), [Effect::ConnectModel(_)]));
    effects.remove(0)
}

fn selected(host: &Host) -> &str {
    host.state.selected_model().unwrap().id.as_str()
}

#[tokio::test]
async fn model_connect_tracks_only_the_painted_provider_under_a_family_search() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    add_provider(&fixture, "http://127.0.0.1:9/v1");
    let file = fixture.paths.model_catalog.as_ref().unwrap();
    let mut catalog = std::fs::read_to_string(file).unwrap();
    catalog.push_str(
        "release={name=\"Glacier View\",released=\"2026-01-07\",family=\"winter-core\"}\n",
    );
    std::fs::write(file, catalog).unwrap();
    let mut host = test_host(&fixture).await;
    workspace_shortcut(&mut host, 'm').await;
    host.state.handle_paste("WINTER-CORE 2026");
    assert_eq!(selected(&host), "test-extra");
    let stale = request(&mut host);
    host.state.handle_paste(" mismatch");
    host.execute_effect(stale).await;
    assert!(matches!(&host.state.overlay, Overlay::Model { .. }));
    assert!(host.state.selected_model().is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    workspace_shortcut(&mut host, 'm').await;
    host.state.handle_paste("glcr vw");
    assert_eq!(selected(&host), "test-extra");
    fork_picker::draw(&mut host, 9, 4);
    connect(&mut host).await;
    assert!(matches!(&host.state.overlay, Overlay::Model { .. }));
    let screen = draw(&mut host);
    for label in [
        "test-extra",
        "Glacier View",
        "winter-core",
        "2026-01-07",
        "second",
        "Ctrl+A",
    ] {
        assert!(screen.contains(label), "{label} {screen}");
    }
    connect(&mut host).await;
    let Target::Providers {
        rows,
        selected: index,
    } = &form(&host).target
    else {
        panic!("expected providers")
    };
    assert_eq!(rows[*index].id, "second");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(selected(&host), "test-extra");
    assert_eq!(host.state.model_menu.query, "glcr vw");
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn model_connect_highlights_unconfigured_provider_and_esc_restores_search_and_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    add_provider(&fixture, "http://127.0.0.1:9/v1");
    let mut host = test_host(&fixture).await;
    fixture.write_workspace_file("draft.pdf", "%PDF-1.7\nlocal\n%%EOF");
    submit_draft(&mut host, "/attach draft.pdf").await;
    host.state.composer.set_text("keep my draft");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();
    let before = std::fs::read(&fixture.paths.auth_file).unwrap();
    let original = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap();
    workspace_shortcut(&mut host, 'm').await;
    host.handle_terminal_event(Event::Paste("TEST-".into()))
        .await;
    host_key_plain(&mut host, KeyCode::End).await;
    assert_eq!(selected(&host), "test-extra");
    assert!(draw(&mut host).contains("Ctrl+A"));
    connect(&mut host).await;
    let Target::Providers {
        rows,
        selected: index,
    } = &form(&host).target
    else {
        panic!("expected providers");
    };
    assert_eq!(rows[*index].id, "second");
    assert_eq!(*index, 1);
    assert!(!form(&host).entering_value);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!form(&host).entering_value);
    assert!(draw(&mut host).contains("Esc Models"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Provider second"));
    host.handle_terminal_event(Event::Paste(KEY.to_owned()))
        .await;
    let masked = draw(&mut host);
    assert!(masked.contains("••••") && !masked.contains(KEY));
    assert!(!format!("{:?}", host.state).contains(KEY));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(selected(&host), "test-extra");
    assert_eq!(host.state.model_menu.query, "TEST-");
    assert!(!draw(&mut host).contains(KEY));
    connect(&mut host).await;
    assert!(form(&host).mask().is_empty());
    assert!(draw(&mut host).contains("Esc Models"));
    host_key_plain(&mut host, KeyCode::Up).await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(selected(&host), "test-extra");
    assert_eq!(host.state.model_menu.query, "TEST-");
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.file_labels().next(), Some(("PDF", "draft.pdf")));
    assert_eq!(host.state.composer.text(), "keep my draft");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert_eq!(host.state.recent_models, ["test-model"]);
    assert_eq!(
        host.runtime
            .repository
            .get_session(host.session_id)
            .unwrap(),
        original
    );
    assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), before);
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn model_connect_ignores_unpainted_empty_repeated_or_superseded_selections() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    workspace_shortcut(&mut host, 'm').await;
    connect(&mut host).await;
    assert_eq!(selected(&host), "test-model");
    fork_picker::draw(&mut host, 10, 4);
    connect(&mut host).await;
    assert_eq!(selected(&host), "test-model");
    draw(&mut host);
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let key = KeyEvent::new_with_kind(KeyCode::Char('a'), KeyModifiers::CONTROL, kind);
        host.handle_terminal_event(Event::Key(key)).await;
        assert_eq!(selected(&host), "test-model");
    }
    let stale = request(&mut host);
    host_key_plain(&mut host, KeyCode::Down).await;
    host.execute_effect(stale).await;
    assert_eq!(selected(&host), "test-cheap");
    let once = request(&mut host);
    host.execute_effect(once.clone()).await;
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.execute_effect(once).await;
    assert_eq!(selected(&host), "test-cheap");
    host.handle_terminal_event(Event::Paste("no-such-model".into()))
        .await;
    assert!(draw(&mut host).contains("No matching models"));
    connect(&mut host).await;
    assert!(matches!(host.state.overlay, Overlay::Model { .. }));
    assert_eq!(host.state.model_menu.query, "no-such-model");
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn model_connect_refuses_changed_project_ambiguous_or_untrusted_destinations() {
    let provider = MockAnthropic::start().await;
    for reason in ["project", "changed", "duplicate", "untrusted", "chat"] {
        let mut fixture = TuiFixture::new(&provider.base_url);
        add_provider(
            &fixture,
            if reason == "untrusted" {
                "http://insecure.invalid/v1"
            } else {
                "http://127.0.0.1:9/v1"
            },
        );
        let mut file = fixture.paths.model_catalog.clone().unwrap();
        if reason == "project" {
            let project = fixture.workspace.join("models.toml");
            std::fs::copy(&file, &project).unwrap();
            file = project;
            fixture.paths.model_catalog = Some(file.clone());
        }
        let mut host = test_host(&fixture).await;
        workspace_shortcut(&mut host, 'm').await;
        host_type(&mut host, "extra").await;
        let event = request(&mut host);
        match reason {
            "changed" => {
                let old = std::fs::read_to_string(&file).unwrap();
                std::fs::write(&file, old.replace("127.0.0.1:9/", "127.0.0.1:8/")).unwrap();
            }
            "duplicate" => {
                let model = host.state.selected_model().unwrap().clone();
                host.runtime.loaded.catalog.models.push(model);
            }
            "chat" => {
                host.runtime
                    .repository
                    .update_session_model(host.session_id, "test-cheap")
                    .unwrap();
            }
            _ => {}
        }
        host.execute_effect(event).await;
        assert_eq!(selected(&host), "test-extra", "{reason}");
        assert_eq!(host.state.model_menu.query, "extra");
        assert!(host.state.model_menu.notice.is_some(), "{reason}");
        assert_local(&host, &provider);
    }
    provider.shutdown();
}

#[tokio::test]
async fn model_connect_drops_approval_interrupted_or_retargeted_save_without_writing() {
    let provider = MockAnthropic::start().await;
    for reason in ["permission", "worker", "workspace", "turn", "model"] {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let before = std::fs::read(&fixture.paths.auth_file).unwrap();
        workspace_shortcut(&mut host, 'm').await;
        draw(&mut host);
        connect(&mut host).await;
        draw(&mut host);
        host_key_plain(&mut host, KeyCode::Enter).await;
        host.handle_terminal_event(Event::Paste(KEY.to_owned()))
            .await;
        let event = confirm(&mut host);
        match reason {
            "permission" => host
                .state
                .present_permission(opencode_core::PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: opencode_core::PermissionAction::Read,
                    target: "pending".into(),
                    description: None,
                }),
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root = fixture.state_root.clone(),
            "turn" => host.state.busy = true,
            "model" => {
                host.runtime
                    .repository
                    .update_session_model(host.session_id, "test-cheap")
                    .unwrap();
            }
            _ => unreachable!(),
        }
        host.execute_effect(event).await;
        assert!(host.state.overlay.is_none());
        if reason == "permission" {
            let request = host.state.pending_permission.as_ref().unwrap();
            assert!(request.answered.is_none());
            assert_eq!(request.request.target, "pending");
        }
        assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), before);
        assert_local(&host, &provider);
    }
    provider.shutdown();
}

#[tokio::test]
async fn model_connect_profile_review_backs_up_before_returning_from_discovery() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let store = fixture.paths.auth_store();
    store.save_profile("anthropic", "work", KEY).unwrap();
    let mut host = test_host(&fixture).await;
    workspace_shortcut(&mut host, 'm').await;
    host_type(&mut host, "cheap").await;
    draw(&mut host);
    connect(&mut host).await;
    review_switch(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(draw(&mut host).contains("Saved profiles"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(draw(&mut host).contains("Esc Models"));
    assert_eq!(
        store.load().unwrap().providers["anthropic"].active_profile(),
        "work"
    );
    review_switch(&mut host).await;
    let save = switch_ticket(&mut host);
    host.execute_effect(save).await;
    assert!(draw(&mut host).contains("Available models"));
    assert!(form(&host).mask().is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(selected(&host), "test-cheap");
    assert_eq!(host.state.model_menu.query, "cheap");
    assert_eq!(
        store.load().unwrap().providers["anthropic"].active_profile(),
        "default"
    );
    assert_eq!(host.state.model_id, "test-model");
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn model_connection_and_effort_have_separate_lifetimes_and_both_return_to_the_same_filter() {
    let provider = MockAnthropic::start().await;
    let fixture = variant_fixture(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("unfinished");
    host.state.open_models();
    host.state.handle_paste("test-cheap");
    assert!(draw(&mut host).contains("→ Effort"));
    host_key_plain(&mut host, KeyCode::Right).await;
    assert!(draw(&mut host).contains("Reasoning effort"));
    connect(&mut host).await;
    assert!(draw(&mut host).contains("Reasoning effort"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    let action = request(&mut host);
    let Effect::ConnectModel(ticket) = action.clone() else {
        panic!("expected connect")
    };
    host.execute_effect(action.clone()).await;
    assert_eq!(form(&host).return_to_models, Some(ticket));
    assert!(draw(&mut host).contains("Esc Models"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(selected(&host), "test-cheap");
    assert_eq!(host.state.model_menu.query, "test-cheap");
    assert!(host.state.model_connection(ticket).is_none());
    host.execute_effect(action).await;
    assert!(draw(&mut host).contains("→ Effort"));
    let abandoned = request(&mut host);
    host.state.close_overlay();
    if let Effect::ConnectModel(id) = &abandoned {
        assert!(host.state.model_connection(*id).is_none());
    }
    host.state.open_models();
    host.state.handle_paste("test-cheap");
    host.execute_effect(abandoned).await;
    assert_eq!(selected(&host), "test-cheap");
    assert_eq!(host.state.composer.text(), "unfinished");
    assert_eq!(host.runner.config().model.id, "test-model");
    assert_local(&host, &provider);
    provider.shutdown();
}

#[tokio::test]
async fn provider_picker_shortcut_is_bound_to_the_painted_model_and_never_enters_a_key() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    add_provider(&fixture, "http://127.0.0.1:9/v1");
    let mut host = test_host(&fixture).await;
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"model.dialog.provider":"f6","stash.delete":"f6"}}"#)
            .unwrap();
    let before = std::fs::read(&fixture.paths.auth_file).unwrap();
    host.state.composer.set_text("preserve this draft");
    workspace_shortcut(&mut host, 'm').await;
    host.state.handle_paste("test-extra");
    assert_eq!(selected(&host), "test-extra");
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert!(matches!(host.state.overlay, Overlay::Model { .. }));
    let visible = draw(&mut host);
    assert!(
        visible.contains("F6 Connect") && !visible.contains("Ctrl+A"),
        "{visible}"
    );
    connect(&mut host).await;
    assert!(matches!(host.state.overlay, Overlay::Model { .. }));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::F(6),
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    )))
    .await;
    assert!(matches!(host.state.overlay, Overlay::Model { .. }));
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::F(6)).await;
    let Target::Providers {
        rows,
        selected: index,
    } = &form(&host).target
    else {
        panic!("provider picker")
    };
    assert_eq!(rows[*index].id, "second");
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert!(!form(&host).entering_value);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(selected(&host), "test-extra");
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"model.dialog.provider":false}}"#).unwrap();
    let disabled = draw(&mut host);
    assert!(!disabled.contains("F6 Connect") && !disabled.contains("Ctrl+A"));
    connect(&mut host).await;
    assert!(matches!(host.state.overlay, Overlay::Model { .. }));
    assert_eq!(host.state.composer.text(), "preserve this draft");
    assert_eq!(std::fs::read(&fixture.paths.auth_file).unwrap(), before);
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}
