use super::slash_pointer::{click, event, paint, DOWN, UP};
use super::*;
use crossterm::event::{MouseButton, MouseEventKind};
use opencode_core::{PermissionAction, PermissionRequest, PermissionRequester};

fn read_request(owner: Uuid) -> PermissionRequest {
    PermissionRequest {
        id: Uuid::new_v4(),
        session_id: owner,
        action: PermissionAction::Read,
        target: "src/synthetic.rs".into(),
        description: None,
    }
}

pub(super) async fn pending(
    host: &mut Host,
    req: PermissionRequest,
) -> tokio::task::JoinHandle<PermissionDecision> {
    let engine = host.runtime.permission_engine.clone();
    let id = req.id;
    let answer = tokio::spawn(async move { engine.request(req).await.unwrap() });
    tokio::time::timeout(Duration::from_secs(4), async {
        while host
            .state
            .pending_permission
            .as_ref()
            .is_none_or(|m| m.request.id != id)
        {
            let event = host.events.recv().await.unwrap();
            host.handle_agent_event(event);
        }
    })
    .await
    .unwrap();
    answer
}

fn show(host: &mut Host) -> crate::tui::state::PermissionChoices {
    let buffer = paint(host, 120, 32);
    let choices = host.state.permission_view.unwrap().choices.unwrap();
    for (target, label) in [(choices.once, "allow once"), (choices.deny, "deny")] {
        let text = (target.left()..target.right())
            .map(|x| buffer[(x, target.y)].symbol())
            .collect::<String>();
        assert!(text.ends_with(label), "{text:?}");
    }
    choices
}

#[tokio::test]
async fn permission_pointer_matches_one_visible_broker_request_and_never_persists_a_grant() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nread='ask'\n");
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    let owner = host.session_id;
    let req = read_request(owner);
    let engine = host.runtime.permission_engine.clone();
    let first = pending(&mut host, req.clone()).await;
    let targets = show(&mut host);
    let once = (targets.once.x + 5, targets.once.y);
    click(&mut host, (targets.once.x + 2, targets.once.y + 1)).await;
    click(&mut host, (targets.once.right() + 5, targets.once.y)).await;
    host.handle_terminal_event(event(UP, once)).await;
    assert!(engine.is_prompt_pending(req.id));
    host.handle_terminal_event(event(DOWN, once)).await;
    assert!(engine.is_prompt_pending(req.id));
    assert_eq!(show(&mut host), targets);
    host.handle_terminal_event(event(UP, once)).await;
    assert!(!engine.is_prompt_pending(req.id));
    assert_eq!(first.await.unwrap(), PermissionDecision::Allow);

    let next = read_request(owner);
    let second = pending(&mut host, next.clone()).await;
    // An entire tap buffered before presentation and a stray release
    // after presentation must not answer the next identical request.
    click(&mut host, once).await;
    let targets = show(&mut host);
    host.handle_terminal_event(event(UP, once)).await;
    assert!(engine.is_prompt_pending(next.id));
    click(&mut host, (targets.deny.x + 10, targets.deny.y)).await;
    assert!(!engine.is_prompt_pending(next.id));
    assert_eq!(second.await.unwrap(), PermissionDecision::Deny);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn permission_pointer_loses_consent_on_resize_focus_motion_or_replaced_review() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nread='ask'\n");
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    let req = read_request(host.session_id);
    let answer = pending(&mut host, req.clone()).await;
    for case in 0..11 {
        let target = show(&mut host).once;
        let origin = (target.x + 1, target.y);
        host.handle_terminal_event(event(DOWN, origin)).await;
        let mut release = event(UP, origin);
        match case {
            0 => release = event(UP, (origin.0 + 1, origin.1)),
            1 => {
                host.handle_terminal_event(event(MouseEventKind::Drag(MouseButton::Left), origin))
                    .await;
            }
            2 => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            3 => {
                host.handle_terminal_event(Event::Resize(104, 27)).await;
            }
            4 => {
                paint(&mut host, 100, 25);
                show(&mut host);
            }
            5 => {
                paint(&mut host, 20, 4);
                show(&mut host);
            }
            6 => {
                host.state.transcript_epoch += 1;
                show(&mut host);
            }
            7 => {
                host.state
                    .pending_permission
                    .as_mut()
                    .unwrap()
                    .request
                    .target = "different".into();
            }
            8 => {
                host.state.view.mouse_capture = false;
            }
            9 => {
                if let Event::Mouse(mouse) = &mut release {
                    mouse.modifiers = KeyModifiers::CONTROL;
                }
            }
            _ => {
                host.handle_terminal_event(Event::Paste("y".into())).await;
            }
        }
        host.handle_terminal_event(release).await;
        assert!(
            host.runtime.permission_engine.is_prompt_pending(req.id),
            "case {case}"
        );
        host.state
            .pending_permission
            .as_mut()
            .unwrap()
            .request
            .target = req.target.clone();
        host.state.view.mouse_capture = true;
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(answer.await.unwrap(), PermissionDecision::Deny);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn permission_pointer_omits_special_requests_and_partly_visible_targets() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    let mut skill = read_request(host.session_id);
    skill.target = "mcp-skill://resolve/server/a".into();
    let mut long = read_request(host.session_id);
    long.target = "x".repeat(4012);
    for req in [skill, long, read_request(Uuid::new_v4())] {
        host.state.present_permission(req);
        paint(&mut host, 96, 17);
        assert!(host.state.permission_view.unwrap().choices.is_none());
        host.state.pending_permission = None;
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
