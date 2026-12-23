//! New confirmations consume pending keys before the first eligible frame.
//! A declined or hidden review never prevents a cancellation.
use super::*;

fn paint(host: &mut Host) -> String {
    super::fork_picker::draw(host, 110, 30)
}

async fn confirm(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

#[tokio::test]
async fn sensitive_stages_wait_for_paint_and_keep_cancellation_immediate() {
    let endpoint = MockAnthropic::start().await;
    for (draft, title) in [
        ("/btw explain", "Review side question"),
        ("/goal explain", "Start goal"),
        ("/handoffs", "Terminal handoffs"),
    ] {
        let fixture = TuiFixture::new(&endpoint.base_url);
        let mut host = test_host(&fixture).await;
        host_type(&mut host, draft).await;
        assert!(!host.awaiting_confirmation_frame());
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.awaiting_confirmation_frame(), "{draft}");
        confirm(&mut host).await;
        assert!(paint(&mut host).contains(title));
        assert!(!host.awaiting_confirmation_frame());
        if draft == "/handoffs" {
            host_key_plain(&mut host, KeyCode::Enter).await;
        } else if draft.starts_with("/btw") {
            // Switching context creates a new billable review.
            host_key_plain(&mut host, KeyCode::Tab).await;
        } else {
            super::fork_picker::draw(&mut host, 42, 6);
        }
        assert!(host.awaiting_confirmation_frame(), "{draft}");
        confirm(&mut host).await;
        assert!(host.awaiting_confirmation_frame());
        if draft == "/handoffs" {
            let visible = paint(&mut host);
            assert!(visible.contains("Confirm terminal handoffs"));
            assert!(visible.contains("Ctrl+Y Turn on globally"));
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(!host.awaiting_confirmation_frame());
        assert!(!host.state.overlay.is_modal());
        assert!(host.active_job.is_none());
        assert!(!fixture.paths.global_config.exists());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn queued_removal_requires_a_new_frame_even_when_steering_is_disabled() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    prepare_queue_job(&mut host);
    queue_text(&mut host, "preserve this").await;
    workspace_shortcut(&mut host, 'q').await;
    assert!(paint(&mut host).contains("preserve this"));
    assert!(!host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(paint(&mut host).contains("Del again to remove"));
    assert!(!host.awaiting_confirmation_frame());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.queued().unwrap()[0], "preserve this");
    assert!(paint(&mut host).contains("preserve this"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(paint(&mut host).contains("Del again to remove"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(host.state.queued().is_none());
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

async fn terminal_key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

fn held(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new_with_kind(
        code,
        KeyModifiers::NONE,
        crossterm::event::KeyEventKind::Repeat,
    ))
}

#[tokio::test]
async fn session_removal_credits_only_a_complete_current_frame_in_the_same_chat() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session = host.session_id;
    let repo = host.runtime.repository.clone();
    host.rename_session(session, "review exactly this".into());
    host.open_sessions();
    host.handle_terminal_event(held(KeyCode::Delete)).await;
    assert!(!host.state.reviewing_delete());
    terminal_key(&mut host, KeyCode::Delete).await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(repo.get_session(session).unwrap().is_some());
    assert!(super::fork_picker::draw(&mut host, 24, 8).contains("Resize for Enter"));
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(repo.get_session(session).unwrap().is_some());
    let review = paint(&mut host);
    for label in [
        "Permanent deletion",
        "review exactly this",
        "Enter / y confirm",
        "Workspace files stay intact.",
    ] {
        assert!(review.contains(label), "{review}");
    }
    assert!(review.contains(&session.to_string()));
    assert!(!host.awaiting_confirmation_frame());
    host.handle_terminal_event(held(KeyCode::Enter)).await;
    host.handle_terminal_event(held(KeyCode::Char('y'))).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert!(repo.get_session(session).unwrap().is_some());
    for event in [
        Event::Resize(99, 22),
        Event::FocusLost,
        Event::Paste("y\r".into()),
    ] {
        host.handle_terminal_event(event).await;
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Enter).await;
        assert!(repo.get_session(session).unwrap().is_some());
        assert!(paint(&mut host).contains("Enter / y confirm"));
        assert!(!host.awaiting_confirmation_frame());
    }
    terminal_key(&mut host, KeyCode::Char('n')).await;
    assert!(!host.state.reviewing_delete());
    terminal_key(&mut host, KeyCode::Delete).await;
    // Even without an intervening frame after cancellation, the old
    // confirmation cannot authorize a new one for the same selection.
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(repo.get_session(session).unwrap().is_some());
    terminal_key(&mut host, KeyCode::Esc).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    paint(&mut host);
    host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1);
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(repo.get_session(session).unwrap().is_some());
    paint(&mut host);
    repo.update_session_title(session, "changed elsewhere")
        .unwrap();
    terminal_key(&mut host, KeyCode::Enter).await;
    assert_eq!(
        repo.get_session(session).unwrap().unwrap().title,
        "changed elsewhere"
    );
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stash_removal_is_bound_to_the_shown_draft_and_live_workspace() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("keep this");
    terminal_key(&mut host, KeyCode::F(9)).await;
    terminal_key(&mut host, KeyCode::F(10)).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(super::fork_picker::draw(&mut host, 28, 8).contains("Enlarge to review"));
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(paint(&mut host).contains("Press Del or Ctrl+D again to remove"));
    assert!(host.state.delete_frame_current());
    host.handle_terminal_event(held(KeyCode::Delete)).await;
    assert_eq!(host.state.stash_len(), 1);
    // Replay the previous menu and paint after a new draft occupied
    // that index. Only the identity of the row distinguishes them.
    let receipt = host.state.painted_delete;
    let menu = host.state.overlay.clone();
    host.state.composer.set_text("newer");
    host.state.stash_draft();
    assert!(host.state.overlay.is_none());
    assert!(host.state.painted_delete.is_none());
    host.state.overlay = menu;
    host.state.painted_delete = receipt;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 2);
    let screen = paint(&mut host);
    assert!(screen.contains("newer") && screen.contains("keep this"));
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert_eq!(host.state.stash_len(), 1);
    assert!(paint(&mut host).contains("keep this"));
    terminal_key(&mut host, KeyCode::Delete).await;
    paint(&mut host);
    host.runtime
        .repository
        .delete_session(host.session_id)
        .unwrap();
    terminal_key(&mut host, KeyCode::Delete).await;
    assert_eq!(host.state.stash_len(), 1);
    terminal_key(&mut host, KeyCode::Esc).await;
    assert!(!host.state.reviewing_delete());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn tool_grant_needs_the_current_unobscured_page_and_unchanged_request() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&f).await;
    host.state
        .present_permission(opencode_core::PermissionRequest {
            session_id: host.session_id,
            id: Uuid::new_v4(),
            action: opencode_core::PermissionAction::Read,
            target: "private/".repeat(500),
            description: None,
        });
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('a')).await;
    assert!(paint(&mut host).contains("permission required"));
    assert!(!host.awaiting_confirmation_frame());
    host.handle_terminal_event(held(KeyCode::Char('y'))).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('a'),
        KeyModifiers::SUPER,
    )))
    .await;
    assert!(host.state.permission_view.unwrap().max > 0);
    terminal_key(&mut host, KeyCode::PageDown).await;
    assert!(host.state.permission_view.unwrap().offset > 0);
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(paint(&mut host).contains("permission required"));
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
    )))
    .await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Char('a')).await;
    assert!(paint(&mut host).contains("Ctrl+F Restore"));
    for e in [
        Event::FocusLost,
        Event::FocusGained,
        Event::Paste("y".into()),
        Event::Resize(15, 6),
    ] {
        host.handle_terminal_event(e).await;
        assert!(host.awaiting_confirmation_frame());
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert!(paint(&mut host).contains("permission required"));
    }
    assert!(super::fork_picker::draw(&mut host, 15, 6).contains("Resize"));
    terminal_key(&mut host, KeyCode::Char('a')).await;
    assert!(paint(&mut host).contains("permission required"));
    host.state
        .pending_permission
        .as_mut()
        .unwrap()
        .request
        .target = "replaced".into();
    terminal_key(&mut host, KeyCode::Char('y')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(paint(&mut host).contains("Permission changed"));
    terminal_key(&mut host, KeyCode::Char('n')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .is_none_or(|modal| modal.answered == Some(PermissionDecision::Deny)));
    endpoint.shutdown();
}

#[tokio::test]
async fn secret_grant_requires_the_exact_destination_and_edit_after_a_full_frame() {
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&f).await;
    let name = "SYNTHETIC_REQUEST";
    let value = "synthetic-placeholder-".repeat(36);
    let _wait = host
        .secrets
        .ask(
            host.session_id,
            "test".into(),
            host.runtime.workspace_root.clone(),
            crate::secrets::validate_secret_request(name, Some("local fixture only"), None)
                .unwrap(),
        )
        .unwrap();
    pump_secret_events(&mut host);
    assert!(host.awaiting_confirmation_frame());
    host.handle_terminal_event(Event::Paste(value.clone()))
        .await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    let page = paint(&mut host);
    assert!(
        page.contains(name)
            && page.contains("Enter save")
            && page.contains(&format!("{} chars", value.chars().count()))
    );
    assert!(!page.contains("synthetic-placeholder"));
    assert!(!host.awaiting_confirmation_frame());
    host.handle_terminal_event(held(KeyCode::Enter)).await;
    host.handle_terminal_event(held(KeyCode::Tab)).await;
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::CONTROL,
    )))
    .await;
    assert_eq!(
        host.state.pending_secret.as_ref().unwrap().scope,
        EnvSecretScope::Project
    );
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("requested: project"));
    assert!(secret_store_for(&host).list_global().unwrap().is_empty());
    terminal_key(&mut host, KeyCode::Tab).await;
    assert!(super::fork_picker::draw(&mut host, 39, 9).contains("Resize"));
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(paint(&mut host).contains("Enter save"));
    terminal_key(&mut host, KeyCode::Backspace).await;
    terminal_key(&mut host, KeyCode::Char('-')).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    paint(&mut host);
    host.state.pending_secret.as_mut().unwrap().name = "CHANGED".into();
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    host.state.pending_secret.as_mut().unwrap().name = name.into();
    paint(&mut host);
    host.state.session_id = Some(Uuid::new_v4());
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(stored_secret(&host, name).is_none());
    host.state.session_id = Some(host.session_id);
    paint(&mut host);
    terminal_key(&mut host, KeyCode::Enter).await;
    pump_secret_events(&mut host);
    assert!(host.state.pending_secret.is_none());
    assert_eq!(stored_secret(&host, name), Some(value));
    assert!(secret_store_for(&host).list_global().unwrap().is_empty());

    let _next = host
        .secrets
        .ask(
            host.session_id,
            "next".into(),
            host.runtime.workspace_root.clone(),
            crate::secrets::validate_secret_request(name, None, Some("global")).unwrap(),
        )
        .unwrap();
    pump_secret_events(&mut host);
    assert!(host.awaiting_confirmation_frame());
    terminal_key(&mut host, KeyCode::Esc).await;
    pump_secret_events(&mut host);
    assert!(host.state.pending_secret.is_none());
    assert!(secret_store_for(&host).list_global().unwrap().is_empty());
    endpoint.shutdown();
}
