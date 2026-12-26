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

fn skill_request(session: Uuid, operation: &str) -> PermissionRequest {
    let mut req = request(session);
    req.target = format!(
        "mcp-skill://{operation}/docs/skill://build/guide/SKILL.md/{}/END",
        "abcdef0123456789".repeat(28)
    );
    req.description = Some("untrusted tool instructions".into());
    req
}

#[test]
fn mcp_review_uses_the_engine_scheme_boundary_and_only_read_actions() {
    use crate::tui::render::requires_full_review;
    let mut req = skill_request(Uuid::new_v4(), "future");
    for prefix in [
        "mcp-skill://",
        r"mcp-skill:\\",
        r"mcp-skill:/\",
        r"mcp-skill:\/",
    ] {
        req.target = format!("{prefix}future/docs");
        assert!(requires_full_review(&req));
    }
    req.action = PermissionAction::Edit;
    assert!(!requires_full_review(&req));
    req.action = PermissionAction::Read;
    for target in [
        "mcp-skill:/notes",
        "mcp-skill:notes",
        "mcp-skills://resolve/docs",
        "notes/mcp-skill://file/docs",
        "history://calls/123",
        "src/file.rs",
    ] {
        req.target = target.into();
        assert!(!requires_full_review(&req), "{target}");
    }
}

#[tokio::test]
async fn skill_prompts_require_consecutive_painted_rows_for_each_request_and_layout() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("unsent draft");
    let first = skill_request(host.session_id, "load");
    let mut next = skill_request(Uuid::new_v4(), "file");
    next.target = next.target.replace('/', "\\");
    host.state.present_permission(first.clone());
    host.state.present_permission(next.clone());
    assert!(answer(&mut host, 'y').is_empty());
    let initial = draw(&mut host, 47, 11);
    assert!(initial.contains("PgDn to review"), "{initial}");
    assert!(!initial.contains("allow once") && !initial.contains("allow always"));
    host_key_plain(&mut host, KeyCode::End).await;
    let end = draw(&mut host, 47, 11);
    assert!(end.contains("Home to review"), "{end}");
    assert!(answer(&mut host, 'Y').is_empty());
    host_key_plain(&mut host, KeyCode::Home).await;
    for _ in 0..32 {
        let screen = draw(&mut host, 47, 11);
        assert!(!screen.contains("allow always"));
        if host.state.permission_view.unwrap().review_complete {
            assert!(screen.contains("allow once"));
            break;
        }
        assert!(answer(&mut host, 'y').is_empty());
        host_key_plain(&mut host, KeyCode::PageDown).await;
    }
    assert!(host.state.permission_view.unwrap().review_complete);
    for key in [
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::ALT),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::NONE, KeyEventKind::Repeat),
    ] {
        assert!(host.state.handle_key(key, Instant::now()).is_empty());
    }
    host.handle_terminal_event(Event::Resize(50, 12)).await;
    assert!(answer(&mut host, 'y').is_empty());
    draw(&mut host, 50, 12);
    assert!(!host.state.permission_view.unwrap().review_complete);
    toggle(&mut host).await;
    assert!(answer(&mut host, 'y').is_empty());
    draw(&mut host, 120, 36);
    assert_eq!(
        answer(&mut host, 'Y'),
        vec![Effect::AnswerPermission {
            request_id: first.id,
            decision: PermissionDecision::Allow
        }]
    );
    host.state.apply_event(&AgentEvent::PermissionResolved {
        request_id: first.id,
        decision: PermissionDecision::Allow,
    });
    assert!(!host.state.permission_fullscreen());
    assert!(answer(&mut host, 'y').is_empty());
    assert!(draw(&mut host, 47, 11).contains("PgDn to review"));
    assert!(answer(&mut host, 'y').is_empty());
    assert!(draw(&mut host, 23, 6).contains("Resize"));
    assert_eq!(
        host.state.handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            Instant::now()
        ),
        vec![Effect::AnswerPermission {
            request_id: next.id,
            decision: PermissionDecision::Deny
        }]
    );
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn skill_host_validates_the_reviewed_request_before_delivering_one_explicit_grant() {
    use opencode_core::permission::PermissionRequester;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config("[permissions]\nread = \"allow\"\n");
    for (operation, scenario) in [
        ("resolve", "unread"),
        ("file", "persistent"),
        ("load", "no press"),
        ("resource", "resized"),
        ("file", "changed"),
        ("resolve", "approved"),
    ] {
        let mut host = test_host(&fixture).await;
        let mut req = skill_request(host.session_id, operation);
        if scenario == "resized" {
            req.target = req.target.replace('/', "\\");
        }
        let request_id = req.id;
        let engine = host.runtime.permission_engine.clone();
        let answer = tokio::spawn(async move { engine.request(req).await.unwrap() });
        tokio::time::timeout(Duration::from_secs(3), async {
            while host.state.pending_permission.is_none() {
                let event = host.events.recv().await.unwrap();
                host.handle_agent_event(event);
            }
        })
        .await
        .unwrap();
        let unread = scenario == "unread";
        let screen = draw(&mut host, 105, if unread { 10 } else { 40 });
        assert!(
            !screen.contains("untrusted tool instructions") && !screen.contains("allow always")
        );
        assert_eq!(host.state.permission_view.unwrap().review_complete, !unread);
        let mut decision = PermissionDecision::Allow;
        match scenario {
            "approved" => host_key_plain(&mut host, KeyCode::Char('y')).await,
            "resized" | "changed" => {
                let effects = host.state.handle_key(
                    KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                    Instant::now(),
                );
                assert_eq!(effects.len(), 1);
                if scenario == "resized" {
                    host.handle_terminal_event(Event::Resize(42, 11)).await;
                } else {
                    host.state
                        .pending_permission
                        .as_mut()
                        .unwrap()
                        .request
                        .target
                        .push_str("/other");
                }
                host.execute_effect(effects.into_iter().next().unwrap())
                    .await;
            }
            _ => {
                if scenario == "persistent" {
                    decision = PermissionDecision::AllowAlways;
                }
                if scenario != "no press" {
                    host.state.pending_permission.as_mut().unwrap().answered = Some(decision);
                }
                host.execute_effect(Effect::AnswerPermission {
                    request_id,
                    decision,
                })
                .await;
            }
        }
        let delivered = tokio::time::timeout(Duration::from_secs(3), answer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            delivered,
            if scenario == "approved" {
                PermissionDecision::Allow
            } else {
                PermissionDecision::Deny
            },
            "{scenario}"
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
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
