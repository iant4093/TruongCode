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
