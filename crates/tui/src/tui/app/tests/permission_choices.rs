use super::permission_feedback::{draw, finish, fixture, key, start};
use super::*;
use crossterm::event::KeyEventKind;

#[tokio::test]
async fn permission_arrows_require_painted_steps_and_a_distinct_project_rule_confirmation() {
    let (provider, _fixture, mut host) = fixture().await;
    let engine = host.runtime.permission_engine.clone();
    let initial = engine.rules().len();
    let reply = start(&mut host, true).await;
    key(&mut host, KeyCode::Right).await;
    let first = draw(&mut host);
    assert!(
        first.contains("← → Select") && !first.contains("Enter Choose"),
        "{first}"
    );
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    key(&mut host, KeyCode::Right).await;
    key(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("> a  allow always"));
    key(&mut host, KeyCode::Enter).await;
    key(&mut host, KeyCode::Char('s')).await;
    let page = draw(&mut host);
    assert!(
        page.contains("This saves a project rule.")
            && page.contains("S Save and run")
            && !page.contains("allow once"),
        "{page}"
    );
    for c in ['y', 'a', 'r'] {
        key(&mut host, KeyCode::Char(c)).await;
    }
    key(&mut host, KeyCode::Enter).await;
    assert!(!reply.is_finished());
    assert_eq!(engine.rules().len(), initial);
    key(&mut host, KeyCode::Esc).await;
    assert!(draw(&mut host).contains("> a  allow always"));
    key(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::Char('s'),
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(!reply.is_finished());
    key(&mut host, KeyCode::Char('s')).await;
    assert_eq!(finish(reply).await, (PermissionDecision::AllowAlways, None));
    assert_eq!(engine.rules().len(), initial + 1);
    assert_eq!(host.state.composer.text(), "unsent draft");
    provider.shutdown();
}

#[tokio::test]
async fn permission_arrow_choice_never_authorizes_through_refocus_resize_replacement_or_pending_input(
) {
    for change in [
        "blur",
        "resize",
        "silent resize",
        "paste",
        "job",
        "changed",
        "selection",
        "resolved",
    ] {
        let (provider, _fixture, mut host) = fixture().await;
        let engine = host.runtime.permission_engine.clone();
        let reply = start(&mut host, true).await;
        let id = host.state.pending_permission.as_ref().unwrap().request.id;
        draw(&mut host);
        key(&mut host, KeyCode::Left).await;
        assert!(draw(&mut host).contains("> n / Esc  deny"));
        key(&mut host, KeyCode::Right).await;
        assert!(draw(&mut host).contains("> y  allow once"));
        match change {
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(88, 21)).await;
            }
            "silent resize" => {
                fork_picker::draw(&mut host, 87, 20);
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("y".to_string()))
                    .await;
            }
            "job" => host.active_job = Some(43),
            "changed" => {
                host.state
                    .pending_permission
                    .as_mut()
                    .unwrap()
                    .request
                    .target = "different".into()
            }
            "selection" => key(&mut host, KeyCode::Right).await,
            _ => assert!(engine.respond(id, PermissionDecision::Deny).await),
        }
        key(&mut host, KeyCode::Enter).await;
        if change != "resolved" {
            assert!(engine.is_prompt_pending(id), "{change}");
            assert!(engine.respond(id, PermissionDecision::Deny).await);
        }
        assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
        assert_eq!(host.state.composer.text(), "unsent draft");
        provider.shutdown();
    }
}

#[tokio::test]
async fn permission_arrow_refuses_unseen_text_and_does_not_arm_standalone_prompts() {
    for tool in [false, true] {
        let (provider, _fixture, mut host) = fixture().await;
        let reply = start(&mut host, tool).await;
        let initial = if tool {
            fork_picker::draw(&mut host, 36, 13)
        } else {
            draw(&mut host)
        };
        assert!(!initial.contains("← → Select"));
        key(&mut host, KeyCode::Right).await;
        draw(&mut host);
        key(&mut host, KeyCode::Enter).await;
        assert!(!reply.is_finished());
        key(&mut host, KeyCode::Left).await;
        draw(&mut host);
        key(&mut host, if tool { KeyCode::Enter } else { KeyCode::Esc }).await;
        assert_eq!(finish(reply).await, (PermissionDecision::Deny, None));
        provider.shutdown();
    }
}

#[test]
fn permission_path_retains_spaces_and_keeps_a_short_basename_visible_in_one_piece() {
    use crate::tui::{render::permission_modal_lines, theme::Theme};
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    for path in [
        "/private/repo  a/世 界.txt",
        "C:/source/  work/greeting.txt",
        "/hello/á  b 👩‍🔬/👩‍🔬.rs",
    ] {
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            action: PermissionAction::Read,
            target: path.into(),
            description: None,
        };
        for width in 14..36 {
            let lines = permission_modal_lines(&request, None, width, &Theme::default());
            let target: Vec<_> = lines
                .iter()
                .skip(3)
                .take_while(|line| !line.spans.is_empty())
                .map(|line| {
                    assert!(line.width() <= width);
                    line.to_string().strip_prefix("  ").unwrap().to_owned()
                })
                .collect();
            assert_eq!(target.concat(), path);
            assert!(
                target
                    .last()
                    .unwrap()
                    .ends_with(path.rsplit('/').next().unwrap()),
                "{path}: {target:?}"
            );
        }
    }
}
