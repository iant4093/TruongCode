use super::*;
use crate::tui::completions::SlashCommand;
use crossterm::event::{KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use opencode_core::{PermissionAction, PermissionRequest};
use ratatui::{backend::TestBackend, buffer::Buffer, Terminal};

pub(super) const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
pub(super) const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);
pub(super) fn paint(host: &mut Host, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let screen = term
        .draw(|frame| render::draw_interactive(frame, &mut host.state))
        .unwrap()
        .area
        .as_size();
    host.paint_completions(screen);
    term.backend().buffer().clone()
}
fn label(frame: &Buffer, name: &str) -> (u16, u16) {
    for y in 0..frame.area.height {
        let text: String = (0..frame.area.width)
            .map(|x| frame[(x, y)].symbol())
            .collect();
        if let Some((before, _)) = text.split_once(&format!("/{name} ")) {
            if before.ends_with("  ") || before.ends_with("▸ ") {
                return (before.chars().count() as u16 + 1, y);
            }
        }
    }
    panic!("missing {name}");
}
fn selected(host: &Host) -> &str {
    let Overlay::Slash {
        matches, selected, ..
    } = &host.state.overlay
    else {
        panic!("lost slash menu")
    };
    &host.state.commands[matches[*selected]].name
}
pub(super) fn event(kind: MouseEventKind, (column, row): (u16, u16)) -> Event {
    Event::Mouse(MouseEvent {
        column,
        row,
        kind,
        modifiers: KeyModifiers::NONE,
    })
}
pub(super) async fn click(host: &mut Host, p: (u16, u16)) {
    for kind in [DOWN, UP] {
        host.handle_terminal_event(event(kind, p)).await;
    }
}
pub(super) async fn key(host: &mut Host, code: KeyCode) {
    host.handle_terminal_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)))
        .await;
}

#[tokio::test]
async fn second_column_help_requires_a_new_unmodified_key_after_click_and_repaint() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for mini in [true, false] {
        let mut host = test_host(&fixture).await;
        host.state.mini_replay = mini.then_some(8);
        host_type(&mut host, "/").await;
        let p = label(&paint(&mut host, 140, 20), "help");
        assert!(p.0 > 64);
        assert_eq!(selected(&host), "plan");
        host.handle_terminal_event(event(DOWN, p)).await;
        assert_eq!(selected(&host), "plan");
        paint(&mut host, 140, 20);
        host.handle_terminal_event(event(UP, p)).await;
        assert_eq!(selected(&host), "help");
        assert!(host.awaiting_confirmation_frame());
        for code in [KeyCode::Enter, KeyCode::Tab] {
            key(&mut host, code).await;
            assert_eq!(selected(&host), "help");
            assert_eq!(host.state.composer.text(), "/");
        }
        let shown = paint(&mut host, 140, 20);
        assert_eq!(shown[(p.0 - 3, p.1)].symbol(), "▸");
        assert!(!host.awaiting_confirmation_frame());
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            let mut enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            enter.kind = kind;
            host.handle_terminal_event(Event::Key(enter)).await;
            assert_eq!(selected(&host), "help");
        }
        key(&mut host, if mini { KeyCode::Tab } else { KeyCode::Enter }).await;
        assert!(matches!(host.state.overlay, Overlay::Help));
        assert!(!host.quitting);
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn wheel_moves_the_slash_highlight_without_scrolling_the_transcript_or_confirming() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host.state.transcript = (0..75)
        .map(|i| TranscriptEntry::User {
            text: format!("row{i}"),
        })
        .collect();
    host.state.scroll_up(9);
    host_type(&mut host, "/").await;
    let p = label(&paint(&mut host, 106, 18), "build");
    let offset = host.state.scroll_back;
    assert!(offset > 0);
    for (kind, name) in [
        (MouseEventKind::ScrollDown, "build"),
        (MouseEventKind::ScrollUp, "plan"),
    ] {
        host.handle_terminal_event(event(kind, p)).await;
        assert_eq!(selected(&host), name);
        assert!(host.awaiting_confirmation_frame());
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(selected(&host), name);
        paint(&mut host, 106, 18);
        assert_eq!(host.state.scroll_back, offset);
        assert_eq!(host.state.mode, AgentMode::Build);
    }
    host.handle_terminal_event(event(MouseEventKind::ScrollDown, p))
        .await;
    host.handle_terminal_event(event(MouseEventKind::ScrollDown, p))
        .await;
    assert_eq!(selected(&host), "compact");
    assert_eq!(host.state.scroll_back, offset);
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, p))
        .await;
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, p))
        .await;
    assert_eq!(selected(&host), "plan");
    paint(&mut host, 106, 18);
    host.handle_terminal_event(event(MouseEventKind::ScrollUp, (1, 2)))
        .await;
    assert_eq!(selected(&host), "plan");
    assert!(host.state.scroll_back > offset);
    key(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/");
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn stale_unpainted_or_crossed_press_cannot_select_a_verb() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in [
        "drag",
        "button",
        "release",
        "shift",
        "stale",
        "different",
        "width",
        "resize",
        "owner",
        "scope",
        "epoch",
        "project",
        "query",
        "capture",
        "focus",
        "job",
        "agent",
        "replaced",
        "protected",
    ] {
        let mut host = test_host(&fixture).await;
        host_type(&mut host, "/").await;
        let p = label(&paint(&mut host, 104, 24), "compact");
        let mut press = event(DOWN, p);
        if let Event::Mouse(ref mut mouse) = press {
            match case {
                "shift" => mouse.modifiers = KeyModifiers::SHIFT,
                "button" => mouse.kind = MouseEventKind::Down(MouseButton::Right),
                "release" => mouse.kind = UP,
                _ => {}
            }
        }
        host.handle_terminal_event(press).await;
        match case {
            "drag" => {
                host.handle_terminal_event(event(MouseEventKind::Drag(MouseButton::Left), p))
                    .await;
            }
            "stale" => host.state.commands[2].description.push_str(" changed"),
            "width" => {
                paint(&mut host, 103, 24);
            }
            "resize" => {
                host.handle_terminal_event(Event::Resize(104, 24)).await;
            }
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "scope" => host.checkout_owner = Arc::new(()),
            "epoch" => host.state.transcript_epoch += 1,
            "project" => host.state.workspace_root.push("new"),
            "query" => host.state.composer.set_text("/oth"),
            "capture" => host.state.view.mouse_capture = false,
            "focus" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "job" => host.job_seq += 1,
            "agent" => host.state.active_agent = Some("different".to_owned()),
            "replaced" => host.state.commands.swap(1, 2),
            "protected" => host.state.composer.mark_clipboard_command(),
            _ => {}
        }
        let end = if case == "different" {
            (p.0, p.1 - 1)
        } else {
            p
        };
        host.handle_terminal_event(event(UP, end)).await;
        assert_eq!(selected(&host), "plan", "{case}");
        assert!(!host.quitting && host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn click_requires_an_intact_template_complete_name_and_current_owner_at_confirmation() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for case in ["ok", "changed", "hidden", "blocked", "owner", "denied"] {
        let mut host = test_host(&fixture).await;
        let mut command = SlashCommand::custom(
            "deliberate-command-choice",
            "Local",
            "never send automatically",
        );
        command.agent = Some("coach".into());
        host.state.commands.insert(1, command);
        host_type(&mut host, "/").await;
        let wide = paint(&mut host, 108, 25);
        let p = label(&wide, "deliberate-command-choice");
        if case == "hidden" {
            let narrow = paint(&mut host, 24, 25);
            assert_eq!(narrow[p].symbol(), "d");
            click(&mut host, p).await;
            assert_eq!(selected(&host), "plan");
            continue;
        }
        click(&mut host, p).await;
        assert_eq!(selected(&host), "deliberate-command-choice");
        assert_eq!(host.state.composer.text(), "/");
        paint(&mut host, 108, 25);
        match case {
            "changed" => host.state.commands[1].template = Some("different command".into()),
            "owner" => host.checkout_owner = Arc::new(()),
            "blocked" => {
                paint(&mut host, 24, 25);
            }
            "denied" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: host.session_id,
                action: PermissionAction::Read,
                target: "sample".into(),
                description: None,
            }),
            _ => {}
        }
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state.composer.text(),
            if case == "ok" {
                "never send automatically"
            } else {
                "/"
            },
            "{case}"
        );
        assert!(!host.quitting && host.active_job.is_none());
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
#[tokio::test]
async fn literal_aliases_and_direct_completion_verbs_remain_keyboard_owned() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for (draft, name) in [
        ("/docs", "help"),
        ("/q", "exit"),
        ("/atta", "attach"),
        ("/goa", "goal"),
        ("/copy", "copy"),
    ] {
        let mut host = test_host(&fixture).await;
        host_type(&mut host, draft).await;
        let screen = paint(&mut host, 114, 28);
        let p = label(&screen, name);
        assert_eq!(screen[(p.0 - 3, p.1)].symbol(), "▸", "{draft}");
        assert_eq!(selected(&host), name, "{draft}");
        let before = host.state.composer.text();
        let typed = host.state.composer.goal_id();
        for _ in 0..2 {
            click(&mut host, p).await;
            assert!(host.awaiting_confirmation_frame());
            key(&mut host, KeyCode::Enter).await;
            paint(&mut host, 114, 28);
            assert_eq!(host.state.composer.text(), before);
            assert_eq!(host.state.composer.goal_id(), typed);
            assert!(
                matches!(host.state.overlay, Overlay::Slash { .. }),
                "after queued Enter {draft}"
            );
            assert_eq!(selected(&host), name);
            assert!(!host.quitting && host.active_job.is_none() && host.active_clipboard.is_none());
        }
        let modified = KeyEvent::new(KeyCode::Tab, KeyModifiers::ALT);
        host.handle_terminal_event(Event::Key(modified)).await;
        assert!(
            matches!(host.state.overlay, Overlay::Slash { .. }),
            "after modified Tab {draft}"
        );
        assert_eq!(selected(&host), name);
        if name == "help" {
            key(&mut host, KeyCode::Enter).await;
            assert!(matches!(host.state.overlay, Overlay::Help));
        } else {
            key(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), before);
            assert!(!host.quitting);
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn pasted_suffix_or_editor_input_never_redeems_a_pending_mouse_choice() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    for paste in [true, false] {
        let mut host = test_host(&fixture).await;
        host_type(&mut host, "/").await;
        let p = label(&paint(&mut host, 114, 27), "help");
        click(&mut host, p).await;
        if paste {
            host.handle_terminal_event(Event::Paste("exit".into()))
                .await;
        } else {
            key(&mut host, KeyCode::Char('q')).await;
        }
        for ctrl in ['s', 'q'] {
            host.handle_terminal_event(Event::Key(KeyEvent::new(
                KeyCode::Char(ctrl),
                KeyModifiers::CONTROL,
            )))
            .await;
        }
        key(&mut host, KeyCode::Enter).await;
        assert_eq!(
            host.state.composer.text(),
            if paste { "/exit" } else { "/q" }
        );
        assert!(!host.quitting && host.active_job.is_none());
        if paste {
            host.state.refresh_completion_overlay();
            let p = label(&paint(&mut host, 114, 27), "exit");
            click(&mut host, p).await;
            assert!(!host.awaiting_confirmation_frame());
        }
    }
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn a_new_question_owns_enter_even_with_a_slash_selection_behind_it() {
    let endpoint = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&endpoint.base_url);
    let mut host = test_host(&fixture).await;
    host_type(&mut host, "/").await;
    let p = label(&paint(&mut host, 115, 29), "help");
    click(&mut host, p).await;
    assert_eq!(selected(&host), "help");
    let prompts: Vec<crate::questions::QuestionPrompt> =
        serde_json::from_value(question_args_one()["questions"].clone()).unwrap();
    let wait = host
        .questions
        .ask(
            host.session_id,
            "question".to_owned(),
            crate::questions::validate_questions(&prompts).unwrap(),
        )
        .unwrap();
    pump_question_events(&mut host);
    key(&mut host, KeyCode::Enter).await;
    assert_eq!(host.questions.pending().len(), 1);
    let frame = paint(&mut host, 115, 29);
    assert!(frame
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>()
        .contains("Which area"));
    assert!(host.can_answer_question());
    key(&mut host, KeyCode::Enter).await;
    pump_question_events(&mut host);
    assert!(host.questions.pending().is_empty());
    let crate::questions::QuestionOutcome::Answered(answers) =
        wait.into_receiver().1.try_recv().unwrap()
    else {
        panic!("expected the question answer")
    };
    assert_eq!(answers[0].selected, vec![0]);
    assert_eq!(host.state.composer.text(), "/");
    assert!(!matches!(host.state.overlay, Overlay::Help));
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}
