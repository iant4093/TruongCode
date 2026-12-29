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
async fn permission_fullscreen_profile_never_grants_or_dispatches_a_chat_shortcut() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(30);
        host.state.keymap = serde_json::from_str(
            r#"{"keybinds":{
            "permission.prompt.fullscreen":"f6", "session.thinking.toggle":"f6"
        }}"#,
        )
        .unwrap();
        let read = request(host.session_id);
        let next = skill_request(host.session_id, "load");
        host.state.composer.set_text("keep draft");
        let view = host.state.view;
        host.state.present_permission(read.clone());
        host.state.present_permission(next.clone());
        let first = draw(&mut host, 128, 36);
        assert!(first.contains("F6 Full screen") && !first.contains("Ctrl+F Full screen"));
        toggle(&mut host).await;
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
                KeyCode::F(6),
                KeyModifiers::NONE,
                kind,
            )))
            .await;
        }
        host.handle_terminal_event(Event::Paste("F6 y".into()))
            .await;
        host_key(&mut host, KeyCode::F(6), KeyModifiers::SHIFT).await;
        assert!(!host.state.permission_fullscreen());
        assert_eq!(host.state.view, view);
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(host.state.permission_fullscreen() && host.state.permission_view.is_none());
        assert!(answer(&mut host, 'y').is_empty() && answer(&mut host, 'a').is_empty());
        let full = draw(&mut host, 128, 36);
        assert!(full.contains("F6 Restore") && full.contains("private_permission.rs"));
        assert!(!full.contains("Ctrl+F") && !full.contains("keep draft"));
        assert_eq!(
            answer(&mut host, 'y'),
            vec![Effect::AnswerPermission {
                request_id: read.id,
                decision: PermissionDecision::Allow,
            }]
        );
        host.state.apply_event(&AgentEvent::PermissionResolved {
            request_id: read.id,
            decision: PermissionDecision::Allow,
        });
        assert!(!host.state.permission_fullscreen());
        let first = draw(&mut host, 46, 12);
        assert!(first.contains("PgDn to review") && first.contains("F6"));
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(answer(&mut host, 'y').is_empty());
        assert!(draw(&mut host, 46, 12).contains("PgDn to review"));
        assert!(answer(&mut host, 'a').is_empty() && answer(&mut host, 'y').is_empty());
        assert_eq!(
            host.state
                .handle_key(KeyEvent::from(KeyCode::Esc), Instant::now()),
            vec![Effect::AnswerPermission {
                request_id: next.id,
                decision: PermissionDecision::Deny,
            }]
        );
        assert_eq!(host.state.view, view);
        assert_eq!(host.state.composer.text(), "keep draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn permission_fullscreen_profile_disable_keeps_review_navigation_deny_and_owner_checks() {
    use crate::tui::theme::ColorMode;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for mini in [false, true] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(30);
        host.state.colors.choice = Some(ColorMode::Never);
        host.state.keymap =
            serde_json::from_str(r#"{"permission.prompt.fullscreen":"none"}"#).unwrap();
        host.state.composer.set_text("private draft");
        let req = skill_request(host.session_id, "file");
        host.state.present_permission(req.clone());
        let narrow = draw(&mut host, 32, 9);
        assert!(narrow.contains("PgUp/Dn") && narrow.contains("PgDn to review"));
        assert!(!narrow.contains("Ctrl+F") && !narrow.contains("Unbound"));
        toggle(&mut host).await;
        host_key_plain(&mut host, KeyCode::F(6)).await;
        assert!(!host.state.permission_fullscreen());
        assert!(answer(&mut host, 'y').is_empty());
        host_key_plain(&mut host, KeyCode::PageDown).await;
        assert!(host.state.permission_view.unwrap().offset > 0);
        host.state.keymap =
            serde_json::from_str(r#"{"permission.prompt.fullscreen":"f7"}"#).unwrap();
        let visible = draw(&mut host, 32, 9);
        assert!(visible.contains("F7") && !visible.contains("Ctrl+F"));
        host.state
            .pending_permission
            .as_mut()
            .unwrap()
            .request
            .target = "changed".into();
        host_key_plain(&mut host, KeyCode::F(7)).await;
        assert!(!host.state.permission_fullscreen());
        let stale = draw(&mut host, 100, 30);
        assert!(!stale.contains("F7") && !stale.contains("private draft"));
        assert!(answer(&mut host, 'a').is_empty());
        assert_eq!(
            answer(&mut host, 'n'),
            vec![Effect::AnswerPermission {
                request_id: req.id,
                decision: PermissionDecision::Deny,
            }]
        );
        assert_eq!(host.state.composer.text(), "private draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn permission_fullscreen_profile_keeps_compact_choices_and_job_resize_hints_current() {
    use super::permission_feedback as feedback;
    use crate::tui::theme::ColorMode;
    for (profile, control) in [
        (r#"{"permission.prompt.fullscreen":"f7"}"#, "F7"),
        (r#"{"permission.prompt.fullscreen":"none"}"#, "Esc Deny"),
    ] {
        let (provider, fixture, mut host) = feedback::fixture().await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        host.state.colors.choice = Some(ColorMode::Never);
        let waiting = feedback::start(&mut host, true).await;
        let controls = draw(&mut host, 50, 14);
        assert!(
            controls.contains(&format!("{control} | R Note | < > Select")),
            "{controls}"
        );
        assert!(!controls.contains("Ctrl+F") && !waiting.is_finished());
        feedback::key(&mut host, KeyCode::Esc).await;
        assert_eq!(
            feedback::finish(waiting).await,
            (PermissionDecision::Deny, None)
        );

        // Exercise the shell review's unavailable geometry without
        // dispatching the returned job request or running a process.
        let mut host = test_host(&fixture).await;
        host.state.keymap = serde_json::from_str(profile).unwrap();
        let mut review = request(host.session_id);
        review.action = PermissionAction::Shell;
        review.target = "bash_output list".into();
        review.description = Some("A complete review requires every row\n".repeat(24));
        assert!(!host.state.request_jobs(false).is_empty());
        let Overlay::Jobs(menu) = &mut host.state.overlay else {
            panic!()
        };
        menu.pending
            .as_mut()
            .unwrap()
            .checks
            .push((review.id, review.target.clone()));
        host.state.present_permission(review.clone());
        let narrow = draw(&mut host, 50, 12);
        assert!(
            narrow.contains("Enlarge to review shell permission") && narrow.contains("Esc denies"),
            "{narrow}"
        );
        assert_eq!(narrow.contains("F7 Full screen"), control == "F7");
        assert!(!narrow.contains("Ctrl+F") && !narrow.contains("allow once"));
        assert!(answer(&mut host, 'y').is_empty());
        host_key_plain(&mut host, KeyCode::F(7)).await;
        assert_eq!(host.state.permission_fullscreen(), control == "F7");
        assert!(!draw(&mut host, 50, 12).contains("F7 Full screen"));
        assert!(answer(&mut host, 'y').is_empty());
        assert_eq!(
            answer(&mut host, 'n'),
            vec![Effect::AnswerPermission {
                request_id: review.id,
                decision: PermissionDecision::Deny,
            }]
        );
        assert!(provider.turn_requests().is_empty());
        provider.shutdown();
    }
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

fn proposal(description: &str) -> PermissionRequest {
    let mut req = request(Uuid::new_v4());
    req.action = PermissionAction::Edit;
    req.description = Some(format!("Proposed file change · {description}"));
    req
}

#[test]
fn relative_preview_lines_count_old_and_new_per_hunk_without_trusting_anchors() {
    let req = proposal(concat!(
        "Apply patch · Preview truncated\nUpdate src/module.rs\n",
        "@@ line 904, 4 original lines\n  first\n- before\n  [no final newline]\n",
        "- obsolete\n+ after\n  second\n  [end of file]\n",
        "@@ arbitrary anchor\n+ @@ synthetic\n+ Update another.rs\n- original\n",
        "Create new.rs\n+ fresh\nMove from a.rs\nMove to b.rs\n+ moved",
    ));
    let theme = crate::tui::theme::Theme::default();
    let rows = render::permission_modal_lines(&req, None, 80, &theme);
    let text = rows.iter().map(ToString::to_string).collect::<Vec<_>>();
    let expected = [
        "1/1   first",
        "2 - before",
        "[no final newline]",
        "3 - obsolete",
        "2 + after",
        "4/3   second",
        "[end of file]",
        "@@ arbitrary anchor",
        "1 + @@ synthetic",
        "2 + Update another.rs",
        "1 - original",
        "Create new.rs",
        "1 + fresh",
        "Move from a.rs",
        "Move to b.rs",
        "1 + moved",
    ];
    assert!(text.iter().any(|line| line.contains("Relative lines")
        && line.contains("- old")
        && line.contains("+ new")));
    let start = text
        .iter()
        .position(|line| line.contains("@@ line 904, 4 original lines"))
        .unwrap()
        + 1;
    let body = &text[start..start + expected.len()];
    assert_eq!(
        body.iter()
            .map(|line| line.trim_start())
            .collect::<Vec<_>>(),
        expected
    );
    for (marker, color) in [
        ("Preview truncated", theme.warning),
        ("@@ arbitrary anchor", theme.diff_hunk),
        ("2 - before", theme.diff_remove),
        ("2 + after", theme.diff_add),
    ] {
        let row = &rows[text.iter().position(|line| line.contains(marker)).unwrap()];
        assert_eq!(row.spans.last().unwrap().style.fg, Some(color));
    }
    assert!(text
        .iter()
        .any(|line| line.contains("Submitted text before matching and formatting.")));
}

#[test]
fn proposal_wraps_without_losing_spaces_or_counting_display_rows() {
    let theme = crate::tui::theme::Theme::default();
    let long = format!("-    {}  TAIL  ", "   界a\u{301} xyz ".repeat(12));
    let req = proposal(&format!(
        "Replace every match\n{long}\n- next\n  [no final newline]\n+ first\n+ last",
    ));
    for (width, numbered) in [(80, true), (46, true), (23, false)] {
        let rows = render::permission_modal_lines(&req, None, width, &theme);
        let lines = rows.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            lines.iter().any(|row| row.contains("Relative lines")),
            numbered
        );
        let start = lines
            .iter()
            .position(|line| line.contains("-    "))
            .unwrap();
        let end = lines
            .iter()
            .position(|line| line.contains("- next"))
            .unwrap();
        assert!(end > start + 1);
        assert!(rows[start..end + 1]
            .iter()
            .all(|line| line.width() <= width));
        let restored: String = rows[start..end]
            .iter()
            .map(|line| line.spans.last().unwrap().content.as_ref())
            .collect();
        assert_eq!(restored, long);
        if numbered {
            assert!(lines[start].trim_start().starts_with("1 -    "));
            assert!(lines[start + 1..end]
                .iter()
                .all(|row| row.trim_start().starts_with("│ ")));
            assert_eq!(lines[end].trim_start(), "2 - next");
            assert_eq!(lines[end + 1].trim_start(), "[no final newline]");
            assert_eq!(lines[end + 2].trim_start(), "1 + first");
            assert_eq!(lines[end + 3].trim_start(), "2 + last");
        } else {
            assert_eq!(lines[end].trim_start(), "- next");
            assert!(lines.iter().any(|line| line.trim_start() == "+ first"));
        }
    }
}

#[test]
fn proposal_annotates_only_recognized_bounded_edits_and_keeps_an_empty_replacement_visible() {
    let theme = crate::tui::theme::Theme::default();
    let review = |req: PermissionRequest| {
        render::permission_modal_lines(&req, None, 80, &theme)
            .into_iter()
            .map(|row| row.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let write = review(proposal(&format!(
        "Write entire file (106 bytes)\n{}+ visible",
        "+ \n".repeat(99)
    )));
    assert!(write.contains("100 + visible"));
    let deletion = review(proposal(
        "Replace one match\n- old\n  [remove matched text]",
    ));
    assert!(deletion.contains("1 - old\n    [remove matched text]"));
    let mut read = proposal("Apply patch\n+ visible");
    read.action = PermissionAction::Read;
    for req in [
        read,
        proposal("Other format\n+ visible"),
        proposal("Apply patch\nunexpected\n+ visible"),
        proposal(&format!("Apply patch\n{}+ visible", "+ line\n".repeat(144))),
    ] {
        let text = review(req);
        assert!(text.contains("+ visible"));
        assert!(!text.contains("Relative lines"));
    }
}

#[tokio::test]
async fn relative_preview_reflow_needs_a_new_frame_before_deny() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    let mut req = proposal(&format!(
        "Replace one match\n{}+ final review marker",
        "- detailed line\n".repeat(55)
    ));
    req.session_id = host.session_id;
    let id = req.id;
    host.state.present_permission(req);
    assert!(draw(&mut host, 130, 22).contains("Relative lines"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(draw(&mut host, 130, 22).contains("1 + final review marker"));
    host.handle_terminal_event(Event::Resize(36, 16)).await;
    assert!(answer(&mut host, 'y').is_empty());
    let small = draw(&mut host, 36, 16);
    assert!(small.contains("+ final review marker") && !small.contains("1 + final review marker"));
    host.handle_terminal_event(Event::Resize(130, 22)).await;
    assert!(answer(&mut host, 'a').is_empty());
    assert!(draw(&mut host, 130, 22).contains("1 + final review marker"));
    assert_eq!(
        answer(&mut host, 'n'),
        vec![Effect::AnswerPermission {
            request_id: id,
            decision: PermissionDecision::Deny,
        }]
    );
    assert!(provider.turn_requests().is_empty());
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
