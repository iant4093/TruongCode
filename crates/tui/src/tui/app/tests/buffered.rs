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
