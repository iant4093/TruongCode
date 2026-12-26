//! A tick can repaint the new size while the corresponding resize event
//! is still in the terminal input queue.
use super::*;
use opencode_core::{PermissionAction, PermissionDecision, PermissionRequest};
use ratatui::layout::Size;

fn paint_at(host: &mut Host, width: u16, height: u16) -> String {
    let visible = crate::tui::app::tests::fork_picker::draw(host, width, height);
    host.review_screen
        .painted(Size::new(width, height), &host.state);
    visible
}

fn read(host: &Host) -> PermissionRequest {
    PermissionRequest {
        session_id: host.session_id,
        id: Uuid::new_v4(),
        action: PermissionAction::Read,
        target: "greeting.txt".into(),
        description: None,
    }
}

async fn expand(host: &mut Host) {
    assert!(paint_at(host, 100, 27).contains("Full screen"));
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
    )))
    .await;
    terminal_key(host, KeyCode::Char('y')).await;
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .unwrap()
        .answered
        .is_none());
    assert!(paint_at(host, 100, 27).contains("Restore"));
}

#[tokio::test]
async fn fresh_read_grant_survives_only_the_resize_that_already_painted_its_expanded_review() {
    let server = MockAnthropic::start().await;
    for mini in [false, true] {
        let fixture = TuiFixture::new(&server.base_url);
        fixture.write_global_config("[permissions]\nread='ask'\n");
        let mut host = test_host(&fixture).await;
        let req = read(&host);
        let answer = super::super::permission_pointer::pending(&mut host, req).await;
        host.state.mini_replay = mini.then_some(1);
        expand(&mut host).await;
        for _ in 0..2 {
            let new = paint_at(&mut host, 118, 34);
            for label in ["permission required", "Restore", "greeting.txt"] {
                assert!(new.contains(label), "{label}: {new}");
            }
        }
        assert!(host.can_grant_tool());
        host.review_screen
            .verify(Size::new(118, 34), &mut host.state);
        host.handle_terminal_event(Event::Resize(118, 34)).await;
        assert!(
            host.can_grant_tool(),
            "a late matching resize discarded the reviewed page"
        );
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(4), answer)
                .await
                .unwrap()
                .unwrap(),
            PermissionDecision::Allow
        );
    }
    assert!(server.turn_requests().is_empty());
    server.shutdown();
}

#[tokio::test]
async fn late_tool_resize_never_rearms_a_stale_or_unreviewed_page() {
    let server = MockAnthropic::start().await;
    for case in [
        "same size",
        "before paint",
        "second",
        "stale",
        "other screen",
        "smaller",
        "focus",
        "intervening key",
        "changed width",
        "request",
        "owner",
        "changed review",
    ] {
        let fixture = TuiFixture::new(&server.base_url);
        let mut host = test_host(&fixture).await;
        let request = read(&host);
        host.state.present_permission(request);
        assert!(paint_at(&mut host, 100, 27).contains("greeting.txt"));
        let size = Size::new(118, 34);
        if !matches!(case, "same size" | "before paint") {
            paint_at(&mut host, 118, 34);
            assert!(host.can_grant_tool());
        }
        match case {
            "same size" => {
                host.handle_terminal_event(Event::Resize(100, 27)).await;
            }
            "before paint" => host.review_screen.verify(size, &mut host.state),
            "second" => {
                host.handle_terminal_event(Event::Resize(118, 34)).await;
                assert!(host.can_grant_tool());
                host.handle_terminal_event(Event::Resize(118, 34)).await;
            }
            "stale" => {
                host.handle_terminal_event(Event::Resize(100, 27)).await;
            }
            "other screen" => {
                host.handle_terminal_event(Event::Resize(118, 34)).await;
                host.review_screen
                    .verify(Size::new(110, 32), &mut host.state);
            }
            _ => {
                match case {
                    "smaller" => {
                        paint_at(&mut host, 15, 6);
                    }
                    "focus" => {
                        host.handle_terminal_event(Event::FocusLost).await;
                    }
                    "intervening key" => terminal_key(&mut host, KeyCode::Char('z')).await,
                    "changed width" => host.state.permission_view.as_mut().unwrap().width -= 1,
                    "request" => {
                        host.state
                            .pending_permission
                            .as_mut()
                            .unwrap()
                            .request
                            .target = "changed.txt".into()
                    }
                    "owner" => host.state.transcript_epoch += 1,
                    "changed review" => host.state.permission_view.as_mut().unwrap().reviewed += 1,
                    _ => unreachable!(),
                }
                host.handle_terminal_event(Event::Resize(118, 34)).await;
            }
        }
        assert!(!host.can_grant_tool(), "{case}");
        terminal_key(&mut host, KeyCode::Char('y')).await;
        assert!(
            host.state
                .pending_permission
                .as_ref()
                .unwrap()
                .answered
                .is_none(),
            "{case}"
        );
    }
    assert!(server.turn_requests().is_empty());
    server.shutdown();
}

#[tokio::test]
async fn secret_resize_accepts_only_the_unchanged_scope_and_never_carries_an_edit() {
    let server = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&server.base_url);
    let mut host = test_host(&fixture).await;
    let name = "SYNTHETIC_RESIZE";
    let _wait = host
        .secrets
        .ask(
            host.session_id,
            "test".into(),
            host.runtime.workspace_root.clone(),
            crate::secrets::validate_secret_request(name, Some("fixture"), None).unwrap(),
        )
        .unwrap();
    pump_secret_events(&mut host);
    host.handle_terminal_event(Event::Paste("synthetic-placeholder".into()))
        .await;
    for width in [100, 118] {
        let page = paint_at(&mut host, width, 34);
        assert!(
            page.contains(name) && page.contains("Enter save") && !page.contains("placeholder")
        );
    }
    host.handle_terminal_event(Event::Resize(118, 34)).await;
    assert!(host.can_grant_tool());
    paint_at(&mut host, 110, 32);
    terminal_key(&mut host, KeyCode::Tab).await;
    host.handle_terminal_event(Event::Resize(110, 32)).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.awaiting_confirmation_frame());
    paint_at(&mut host, 110, 32);
    paint_at(&mut host, 118, 34);
    terminal_key(&mut host, KeyCode::Char('q')).await;
    host.handle_terminal_event(Event::Resize(118, 34)).await;
    terminal_key(&mut host, KeyCode::Enter).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(stored_secret(&host, name).is_none());
    assert!(secret_store_for(&host).list_global().unwrap().is_empty());
    terminal_key(&mut host, KeyCode::Esc).await;
    server.shutdown();
}
