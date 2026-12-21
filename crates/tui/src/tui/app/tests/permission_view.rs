use super::*;
use crossterm::event::{KeyEventKind, MouseEventKind};
use opencode_core::{PermissionAction, PermissionRequest};

fn request(session_id: Uuid) -> PermissionRequest {
    PermissionRequest {
        id: Uuid::new_v4(),
        session_id,
        action: PermissionAction::Read,
        target: "src/private_permission.rs".into(),
        description: None,
    }
}

fn draw(host: &mut Host, width: u16, height: u16) -> String {
    super::fork_picker::draw(host, width, height)
}

async fn toggle(host: &mut Host) {
    host_key(host, KeyCode::Char('f'), KeyModifiers::CONTROL).await;
}

fn answer(host: &mut Host, letter: char) -> Vec<Effect> {
    host.state.handle_key(
        KeyEvent::new(KeyCode::Char(letter), KeyModifiers::NONE),
        Instant::now(),
    )
}

#[tokio::test]
async fn expanded_permission_is_local_to_one_request_including_delegated_approvals() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.composer.set_text("draft stays here");
    let first = request(host.session_id);
    let next = request(Uuid::new_v4());
    host.state.present_permission(first.clone());
    host.state.present_permission(next.clone());
    let screen = draw(&mut host, 140, 42);
    assert!(screen.contains("Ctrl+F Full screen") && screen.contains("allow once"));
    assert_eq!(host.state.permission_view.unwrap().width, 80);
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('f'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(!host.state.permission_fullscreen());
    toggle(&mut host).await;
    assert!(host.state.permission_fullscreen());
    assert!(host.state.permission_view.is_none());
    assert!(answer(&mut host, 'a').is_empty());
    let screen = draw(&mut host, 140, 42);
    assert!(screen.contains("Ctrl+F Restore"));
    assert!(!screen.contains("draft stays here"));
    assert!(screen.contains("private_permission.rs"));
    assert_eq!(host.state.permission_view.unwrap().width, 138);
    assert!(screen
        .chars()
        .skip(140 * 37)
        .collect::<String>()
        .contains("allow once"));
    toggle(&mut host).await;
    assert!(answer(&mut host, 'y').is_empty());
    assert!(draw(&mut host, 140, 42).contains("Ctrl+F Full screen"));
    toggle(&mut host).await;
    draw(&mut host, 140, 42);
    host.state.permission_response_lost(first.id);
    assert!(!host.state.permission_fullscreen());
    let screen = draw(&mut host, 140, 42);
    assert!(screen.contains("subagent permission"));
    assert!(screen.contains(&next.session_id.to_string()[..8]));
    assert_eq!(host.state.permission_view.unwrap().width, 80);
    toggle(&mut host).await;
    draw(&mut host, 140, 42);
    assert_eq!(
        answer(&mut host, 'y'),
        vec![Effect::AnswerPermission {
            request_id: next.id,
            decision: PermissionDecision::Allow
        }]
    );
    assert_eq!(host.state.composer.text(), "draft stays here");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn changed_owner_or_payload_and_tiny_frames_do_not_show_or_approve_old_permissions() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    for attempt in 0..3 {
        let mut host = test_host(&f).await;
        let first = request(host.session_id);
        host.state.present_permission(first.clone());
        draw(&mut host, 80, 24);
        toggle(&mut host).await;
        assert!(draw(&mut host, 80, 24).contains("private_permission.rs"));
        host.handle_terminal_event(Event::Resize(22, 6)).await;
        assert!(host.state.permission_view.is_none());
        assert!(answer(&mut host, 'y').is_empty());
        assert!(draw(&mut host, 22, 6).contains("Resize"));
        assert!(answer(&mut host, 'a').is_empty());
        assert!(draw(&mut host, 80, 24).contains("Ctrl+F Restore"));
        match attempt {
            0 => host.state.session_id = Some(Uuid::new_v4()),
            1 => host.state.workspace_root.push("other"),
            _ => {
                host.state
                    .pending_permission
                    .as_mut()
                    .unwrap()
                    .request
                    .target = "different".into()
            }
        }
        assert!(answer(&mut host, 'y').is_empty());
        let hidden = draw(&mut host, 80, 24);
        assert!(!hidden.contains("private_permission.rs") && !hidden.contains("different"));
        assert!(!host.state.permission_fullscreen());
        assert!(host.state.permission_view.is_none());
        assert!(answer(&mut host, 'a').is_empty());
        assert_eq!(
            answer(&mut host, 'n'),
            vec![Effect::AnswerPermission {
                request_id: first.id,
                decision: PermissionDecision::Deny
            }]
        );
    }
    provider.shutdown();
}

#[tokio::test]
async fn one_time_chat_reviews_require_contiguous_paint_after_enlargement_scroll_and_resize() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let mut req = request(host.session_id);
    req.action = PermissionAction::Subagent;
    req.target = format!("session://prompt/{}", host.session_id);
    req.description = Some(format!(
        "Read the complete request\n{}Final reviewed row",
        "A line requiring review\n".repeat(70)
    ));
    host.state.present_permission(req.clone());
    host.state.view.mouse_capture = true;
    draw(&mut host, 65, 12);
    host_key_plain(&mut host, KeyCode::PageDown).await;
    draw(&mut host, 65, 12);
    assert!(host.state.permission_view.unwrap().offset > 0);
    toggle(&mut host).await;
    let expanded = draw(&mut host, 65, 12);
    assert!(expanded.contains("Ctrl+F Restore") && expanded.contains("PgDn to review"));
    assert_eq!(host.state.permission_view.unwrap().offset, 0);
    host.state.handle_mouse(MouseEventKind::ScrollDown);
    assert!(host.state.permission_view.unwrap().offset > 0);
    draw(&mut host, 65, 12);
    host.state.handle_mouse(MouseEventKind::ScrollUp);
    assert_eq!(host.state.permission_view.unwrap().offset, 0);
    host.state.view.mouse_capture = false;
    host.state.handle_mouse(MouseEventKind::ScrollDown);
    assert_eq!(host.state.permission_view.unwrap().offset, 0);
    host_key_plain(&mut host, KeyCode::End).await;
    let last = draw(&mut host, 65, 12);
    assert!(last.contains("Home to review"));
    assert!(last.contains("Final reviewed row"));
    assert!(answer(&mut host, 'y').is_empty());
    host_key_plain(&mut host, KeyCode::Home).await;
    draw(&mut host, 65, 12);
    for _ in 0..25 {
        host_key_plain(&mut host, KeyCode::PageDown).await;
        draw(&mut host, 65, 12);
        if host.state.permission_view.unwrap().review_complete {
            break;
        }
    }
    assert!(host.state.permission_view.unwrap().review_complete);
    assert!(answer(&mut host, 'a').is_empty());
    host.handle_terminal_event(Event::Resize(65, 14)).await;
    assert!(answer(&mut host, 'y').is_empty());
    draw(&mut host, 65, 14);
    assert!(!host.state.permission_view.unwrap().review_complete);
    toggle(&mut host).await;
    assert!(answer(&mut host, 'y').is_empty());
    draw(&mut host, 110, 115);
    assert_eq!(
        answer(&mut host, 'y'),
        vec![Effect::AnswerPermission {
            request_id: req.id,
            decision: PermissionDecision::Allow
        }]
    );
    provider.shutdown();
}

#[tokio::test]
async fn ordinary_file_review_keeps_its_end_visible_after_switching_layout_and_resize() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let mut req = request(host.session_id);
    req.action = PermissionAction::Edit;
    req.description = Some(format!(
        "Proposed file change · Apply patch\n{}\n+ final review marker",
        "+ detailed line\n".repeat(55)
    ));
    host.state.present_permission(req);
    draw(&mut host, 130, 20);
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(draw(&mut host, 130, 20).contains("final review marker"));
    toggle(&mut host).await;
    assert!(draw(&mut host, 130, 20).contains("final review marker"));
    host.handle_terminal_event(Event::Resize(47, 14)).await;
    assert!(answer(&mut host, 'y').is_empty());
    assert!(draw(&mut host, 47, 14).contains("final review marker"));
    toggle(&mut host).await;
    assert!(draw(&mut host, 47, 14).contains("final review marker"));
    provider.shutdown();
}

#[tokio::test]
async fn a_requester_change_resets_expansion_and_needs_a_new_delegated_frame() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.present_permission(request(host.session_id));
    toggle(&mut host).await;
    assert!(draw(&mut host, 120, 32).contains("Ctrl+F Restore"));
    host.state
        .pending_permission
        .as_mut()
        .unwrap()
        .request
        .session_id = Uuid::new_v4();
    assert!(answer(&mut host, 'y').is_empty());
    let child = draw(&mut host, 120, 32);
    assert!(child.contains("subagent permission") && child.contains("Ctrl+F Full screen"));
    assert!(!host.state.permission_fullscreen());
    assert_eq!(host.state.permission_view.unwrap().offset, 0);
    provider.shutdown();
}
