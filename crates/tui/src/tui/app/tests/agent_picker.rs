use super::*;
use crossterm::event::KeyEventKind;
use opencode_core::permission::{PermissionAction, PermissionRequest};

fn roster(provider: &MockAnthropic) -> TuiFixture {
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_project_agent("coach","---\ndescription: Release guide\nmode: primary\nmodel: test-cheap\ntools: read, glob\n---\nPRIVATE_COACH_BODY");
    fixture.write_project_agent(
        "worker",
        "---\ndescription: HIDDEN_WORKER\nmode: subagent\n---\nPRIVATE_WORKER_BODY",
    );
    fixture
}

async fn press(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

fn unchanged(host: &Host) {
    assert_eq!(host.active_agent, None);
    assert_eq!(host.state.active_agent, None);
    assert_eq!(
        host.runtime
            .repository
            .get_session_agent(host.session_id)
            .unwrap(),
        None
    );
    assert!(host.state.composer.history().is_empty());
    assert_eq!(host.state.composer.text(), "my existing draft");
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn agent_picker_selects_only_a_fresh_complete_and_visible_identity() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("my existing draft");
    host.state.open_agents();
    let start = fork_picker::draw(&mut host, 100, 25);
    for shown in [
        "Search agents",
        "coach",
        "Default coding agent",
        "Release guide",
        "tools: Only: read, glob",
        "model: test-cheap",
    ] {
        assert!(start.contains(shown), "{shown} {start}");
    }
    for private in ["HIDDEN_WORKER", "PRIVATE_COACH_BODY", "PRIVATE_WORKER_BODY"] {
        assert!(!start.contains(private));
    }
    host.handle_terminal_event(Event::Paste("RLS GDE glob cheap".into()))
        .await;
    press(&mut host, KeyCode::Enter).await;
    unchanged(&host);
    assert!(fork_picker::draw(&mut host, 22, 5).contains("Enlarge"));
    press(&mut host, KeyCode::Tab).await;
    unchanged(&host);
    let matches = fork_picker::draw(&mut host, 104, 25);
    assert!(
        matches.contains("coach") && !matches.contains("Default coding agent"),
        "{matches}"
    );
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    unchanged(&host);
    host.handle_terminal_event(Event::Resize(80, 25)).await;
    press(&mut host, KeyCode::Enter).await;
    unchanged(&host);
    assert!(fork_picker::draw(&mut host, 80, 25).contains("Release guide"));
    press(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.active_agent.as_deref(), Some("coach"));
    assert_eq!(host.active_agent.as_deref(), Some("coach"));
    assert_eq!(
        host.runtime
            .repository
            .get_session_agent(host.session_id)
            .unwrap()
            .as_deref(),
        Some("coach")
    );
    assert_eq!(host.state.composer.text(), "my existing draft");
    assert!(host.state.composer.history().is_empty());
    host.state.open_agents();
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 1 }));
    let restored = fork_picker::draw(&mut host, 92, 21);
    assert!(restored.contains("Search agents") && restored.contains("agent · current coach"));
    press(&mut host, KeyCode::Esc).await;
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn agent_picker_does_not_reuse_a_stale_choice_or_untrusted_paste() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    for case in [
        "reload",
        "mutate",
        "focus",
        "owner",
        "permission",
        "multiline",
        "oversize",
        "private",
        "worker",
        "empty",
        "narrow",
        "busy",
    ] {
        let mut host = test_host(&fixture).await;
        host.state.composer.set_text("my existing draft");
        host.state.open_agents();
        press(&mut host, KeyCode::Down).await;
        assert!(fork_picker::draw(&mut host, 90, 23).contains("coach"));
        match case {
            "reload" => host.state.set_agents(host.state.agents.clone()),
            "mutate" => host.state.agents.swap(0, 1),
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "permission" => {
                host.state.present_permission(PermissionRequest {
                    id: Uuid::new_v4(),
                    session_id: host.session_id,
                    action: PermissionAction::Read,
                    target: "request.txt".into(),
                    description: None,
                });
                assert!(host
                    .state
                    .handle_key(
                        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                        Instant::now()
                    )
                    .is_empty());
                assert!(host
                    .state
                    .pending_permission
                    .as_ref()
                    .unwrap()
                    .answered
                    .is_none());
                let screen = fork_picker::draw(&mut host, 90, 23);
                assert!(
                    screen.to_lowercase().contains("permission required")
                        && !screen.contains("Release guide")
                );
                host.state.pending_permission = None;
            }
            "narrow" => {
                host.state.agents[1].id = "agent".repeat(12);
                host.state.open_agents();
                press(&mut host, KeyCode::Down).await;
                assert!(fork_picker::draw(&mut host, 36, 13).contains("Widen"));
            }
            "busy" => host.state.busy = true,
            _ => {
                let text = match case {
                    "multiline" => "coach\n/agent coach".to_owned(),
                    "oversize" => "α".repeat(129),
                    "private" => "token=NEVER_SHOW_THIS".to_owned(),
                    "worker" => "HIDDEN_WORKER".to_owned(),
                    _ => "nobody".to_owned(),
                };
                host.handle_terminal_event(Event::Paste(text)).await;
                let screen = fork_picker::draw(&mut host, 100, 27);
                assert!(!screen.contains("NEVER_SHOW_THIS") && !screen.contains("/agent coach"));
                assert!(
                    screen.contains("No matching primary") || screen.contains("Use one line"),
                    "{case} {screen}"
                );
            }
        }
        press(&mut host, KeyCode::Enter).await;
        unchanged(&host);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
#[tokio::test]
async fn agent_picker_pages_visible_profiles_and_keeps_policy_search_private() {
    let provider = MockAnthropic::start().await;
    let fixture = roster(&provider);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("my existing draft");
    for index in 0..11 {
        let mut row = host.state.agents[1].clone();
        row.id = format!("choice{index:02}");
        row.description = if index == 2 {
            "authorization=NEVER_SHOW_THIS".into()
        } else {
            format!("Édition 東京 {index}")
        };
        if index == 2 {
            row.tools = "api_key=NEVER_SHOW_THIS".into();
            row.model = "unsafe\u{202e}NEVER_SHOW_THIS".into();
        }
        host.state.agents.push(row);
    }
    host.state.open_agents();
    let narrow = fork_picker::draw(&mut host, 34, 9);
    assert!(narrow.contains("Search agents · ↑↓ Enter Esc"), "{narrow}");
    let screen = fork_picker::draw(&mut host, 95, 44);
    assert!(screen.contains("(hidden)") && !screen.contains("NEVER_SHOW_THIS"));
    host.handle_terminal_event(Event::Paste("task-guide".into()))
        .await;
    assert!(!host.state.current_agent_menu().unwrap().invalid);
    for ch in " tokenizer glob".chars() {
        host_key(&mut host, KeyCode::Char(ch), KeyModifiers::NONE).await;
    }
    assert_eq!(
        host.state.current_agent_menu().unwrap().query.as_str(),
        "task-guide tokenizer glob"
    );
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    for ch in "token=NEVER_SHOW_THIS".chars() {
        host_key(&mut host, KeyCode::Char(ch), KeyModifiers::NONE).await;
    }
    assert!(host.state.current_agent_menu().unwrap().invalid);
    assert!(host.state.current_agent_menu().unwrap().query.is_empty());
    assert!(!fork_picker::draw(&mut host, 95, 23).contains("NEVER_SHOW_THIS"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    assert!(!host.state.current_agent_menu().unwrap().invalid);
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.handle_terminal_event(Event::Paste("NEVER_SHOW_THIS".into()))
        .await;
    assert!(fork_picker::draw(&mut host, 95, 23).contains("No matching primary"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.handle_terminal_event(Event::Paste("ÉDITION 東京 glob".into()))
        .await;
    let screen = fork_picker::draw(&mut host, 87, 11);
    assert_eq!(host.state.current_agent_menu().unwrap().page, 3);
    assert!(
        screen.contains("choice00") && screen.contains("choice03") && !screen.contains("choice02")
    );
    press(&mut host, KeyCode::PageDown).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 3 }));
    press(&mut host, KeyCode::End).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 9 }));
    assert!(fork_picker::draw(&mut host, 87, 11).contains("choice10"));
    press(&mut host, KeyCode::PageUp).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 6 }));
    press(&mut host, KeyCode::Home).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 0 }));
    press(&mut host, KeyCode::Up).await;
    assert!(matches!(host.state.overlay, Overlay::Agent { selected: 9 }));
    press(&mut host, KeyCode::Esc).await;
    unchanged(&host);
    assert!(host.state.agent_menu.is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
