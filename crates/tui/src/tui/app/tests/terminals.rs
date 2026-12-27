use super::*;
use ratatui::layout::Size;

fn draw(host: &mut Host) -> String {
    host.sync_terminals();
    let screen = fork_picker::draw(host, 130, 32);
    host.state.terminals.painted_chat();
    screen
}

fn press(host: &mut Host, code: KeyCode) -> bool {
    host.terminal_input(
        &Event::Key(KeyEvent::new(code, KeyModifiers::NONE)),
        Size::new(130, 32),
        true,
    )
}

fn type_review(host: &mut Host, text: &str) {
    for ch in text.chars() {
        assert!(press(host, KeyCode::Char(ch)));
    }
}

fn shell() -> &'static str {
    if cfg!(windows) {
        "cmd"
    } else {
        "sh"
    }
}

#[tokio::test]
async fn empty_terminal_picker_requires_new_selection_before_open_review_and_keeps_the_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host.state.composer.set_text("saved draft");
    host.open_terminal(id, Some("list"));
    assert!(host.state.terminals.waiting());
    assert!(host.awaiting_confirmation_frame());
    assert!(press(&mut host, KeyCode::Enter));
    let menu = draw(&mut host);
    assert!(menu.contains("› + New terminal"), "{menu}");
    assert!(!menu.contains("saved draft") && !menu.contains("Shell"));
    assert!(host.terminal_input(&Event::Paste("OPEN".into()), Size::new(130, 32), true));
    assert!(press(&mut host, KeyCode::Char('x')));
    assert!(press(&mut host, KeyCode::Char('1')));
    assert_eq!(menu, draw(&mut host));
    assert!(press(&mut host, KeyCode::Char('n')));
    type_review(&mut host, "OPEN");
    assert!(press(&mut host, KeyCode::Enter));
    let review = draw(&mut host);
    assert!(review.contains("Type OPEN then Enter"), "{review}");
    assert!(!review.contains("OPEN  ↵"));
    assert!(press(&mut host, KeyCode::Esc));
    assert!(press(&mut host, KeyCode::Enter));
    assert!(draw(&mut host).contains("saved draft"));
    assert!(!host.state.terminals.private());
    assert!(!host.state.terminals.bound());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn empty_terminal_picker_rechecks_the_route_owner_and_policy_and_never_approves() {
    let provider = MockAnthropic::start().await;
    for reason in [
        "denied",
        "agent",
        "blurred",
        "barrier",
        "worker",
        "session",
        "runner",
        "focus",
        "mode",
        "archive",
        "policy",
        "cancelled",
        "busy",
    ] {
        let fixture = TuiFixture::new(&provider.base_url);
        if reason == "denied" {
            fixture.write_global_config("[permissions]\nshell = 'deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        match reason {
            "agent" => host.state.active_agent = Some("different".into()),
            "blurred" => host.state.directory_blurred = true,
            "barrier" => host.state.picker_barrier = true,
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            _ => {}
        }
        host.open_terminal(id, Some("list"));
        if matches!(
            reason,
            "denied" | "agent" | "blurred" | "worker" | "barrier"
        ) {
            assert!(!host.state.terminals.private(), "{reason}");
            assert!(!host.state.terminals.bound(), "{reason}");
            assert_eq!(host.state.picker_barrier, reason == "barrier");
            continue;
        }
        assert!(draw(&mut host).contains("› + New terminal"), "{reason}");
        match reason {
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "runner" => host.rebuild_runner(),
            "focus" => assert!(!host.terminal_input(&Event::FocusLost, Size::new(130, 32), true)),
            "mode" => host.state.mode = AgentMode::Plan,
            "archive" => host
                .runtime
                .repository
                .set_session_archived(id, true)
                .unwrap(),
            "policy" => fixture.write_global_config("[permissions]\nshell = 'deny'\n"),
            "cancelled" => host.runner.cancel(),
            "busy" => host.state.busy = true,
            _ => unreachable!(),
        }
        assert!(press(&mut host, KeyCode::Enter));
        assert!(!host.state.terminals.bound(), "{reason}");
        assert!(!host.state.terminals.visible(), "{reason}");
        assert!(!draw(&mut host).contains("Type OPEN"), "{reason}");
        assert!(host
            .runtime
            .repository
            .load_messages(id)
            .unwrap()
            .is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn pending_shell_approval_ignores_typeahead_and_preserves_chat_and_history() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host.state.composer.set_text("my private draft");
    host.open_terminal(id, Some(shell()));
    assert!(
        host.state.terminals.waiting(),
        "{:?}",
        host.state.transcript
    );
    assert!(host.awaiting_confirmation_frame());
    type_review(&mut host, "OPEN");
    assert!(press(&mut host, KeyCode::Enter));
    let review = draw(&mut host);
    assert!(review.contains("Open local terminal"), "{review}");
    assert!(review.contains("Type OPEN then Enter") && review.contains("Shell"));
    assert!(!review.contains("my private draft"));
    assert!(host.terminal_input(&Event::Paste("OPEN".into()), Size::new(130, 32), true));
    assert!(press(&mut host, KeyCode::Enter));
    assert!(draw(&mut host).contains("Open local terminal"));
    type_review(&mut host, "OPEN");
    assert!(press(&mut host, KeyCode::Enter));
    assert!(draw(&mut host).contains("Open local terminal"));
    assert!(press(&mut host, KeyCode::Esc));
    // Nothing buffered at dismissal may fall into the regular composer.
    assert!(press(&mut host, KeyCode::Enter));
    assert!(!host.state.terminals.visible());
    assert!(draw(&mut host).contains("my private draft"));
    assert_eq!(host.state.composer.text(), "my private draft");
    assert!(!host.state.terminals.bound());
    assert!(!host.state.terminals.private());
    assert!(!host.state.busy);
    assert!(host
        .runtime
        .repository
        .load_messages(id)
        .unwrap()
        .is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn terminal_owner_and_saved_denials_are_checked_before_any_spawn() {
    let provider = MockAnthropic::start().await;
    for reason in ["denied", "session", "runner", "focus", "mode", "archive"] {
        let fixture = TuiFixture::new(&provider.base_url);
        if reason == "denied" {
            fixture.write_global_config("[permissions]\nshell = 'deny'\n");
        }
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        host.open_terminal(id, Some(shell()));
        if reason == "denied" {
            assert!(!host.state.terminals.private());
            assert!(!host.state.terminals.bound());
            continue;
        }
        assert!(draw(&mut host).contains("Open local terminal"), "{reason}");
        type_review(&mut host, "OPEN");
        assert!(draw(&mut host).contains("OPEN  ↵"));
        match reason {
            "session" => host.state.session_id = Some(Uuid::new_v4()),
            "runner" => host.rebuild_runner(),
            "focus" => assert!(!host.terminal_input(&Event::FocusLost, Size::new(130, 32), true)),
            "mode" => host.state.mode = AgentMode::Plan,
            "archive" => host
                .runtime
                .repository
                .set_session_archived(id, true)
                .unwrap(),
            _ => unreachable!(),
        }
        assert!(press(&mut host, KeyCode::Enter));
        assert!(!host.state.terminals.bound(), "{reason}");
        assert!(!host.state.terminals.visible(), "{reason}");
        assert!(!host.state.busy);
    }
    provider.shutdown();
}

#[tokio::test]
async fn terminal_dismissal_and_modal_handoff_disarm_queued_input() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let id = host.session_id;
    host.open_terminal(id, Some(shell()));
    assert!(draw(&mut host).contains("Open local terminal"));
    type_review(&mut host, "OP");
    host.state.overlay = Overlay::ConfirmExit;
    assert!(host.sync_terminals());
    assert!(!host.state.terminals.visible());
    assert!(press(&mut host, KeyCode::Enter));
    assert!(matches!(host.state.overlay, Overlay::ConfirmExit));
    draw(&mut host);
    assert!(!host.state.terminals.private());
    assert!(!host.quitting);
    provider.shutdown();
}
