use super::*;
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use MouseButton::{Left, Right};
use MouseEventKind::{Down, Drag, Up};

const FIRST: i64 = 1_704_164_640_000;

fn row(host: &mut Host, text: &str, at: i64) -> Message {
    let prompt = Message::text(host.session_id, Role::User, text, at);
    host.runtime.repository.append_message(&prompt).unwrap();
    host.state.load_messages(std::slice::from_ref(&prompt));
    prompt
}

async fn timeline(provider: &MockAnthropic, mini: bool) -> (TuiFixture, Host, Message) {
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.view.mouse_capture = true;
    host.state.mini_replay = mini.then_some(24);
    host.state.mini_quiet = mini;
    row(&mut host, "alpha saved", FIRST);
    let middle = row(&mut host, "βeta saved", FIRST + 60_000);
    row(&mut host, "gamma saved", FIRST + 120_000);
    host.state.composer.set_text("unchanged draft");
    host.state.composer.move_left();
    seek(&mut host, "saved");
    (f, host, middle)
}

fn focus(host: &Host) -> usize {
    let Overlay::Navigation {
        matches, selected, ..
    } = &host.state.overlay
    else {
        panic!("timeline missing");
    };
    matches[*selected]
}

fn occurrence(host: &Host) -> usize {
    let Overlay::Navigation { occurrence, .. } = &host.state.overlay else {
        panic!("search unexpectedly closed")
    };
    *occurrence
}

#[tokio::test]
async fn navigation_filter_grapheme_edits_invalidate_a_prior_pointer_press_and_preserve_the_draft()
{
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_fixture, mut host, _) = timeline(&provider, mini).await;
        let target = point(&draw(&mut host, 106, 23), "2024-01-02 03:05 UTC");
        pointer(&mut host, Down(Left), target).await;
        for prompts_only in [true, false] {
            if !prompts_only {
                host.state.open_navigation(false, "saved");
            }
            host.handle_terminal_event(Event::Paste("👩‍💻a\u{308}".into()))
                .await;
            for expected in ["saved👩‍💻", "saved"] {
                physical(&mut host, KeyCode::Backspace).await;
                assert!(
                    matches!(&host.state.overlay,Overlay::Navigation{query,..} if query==expected)
                );
            }
            assert_eq!(focus(&host), 2);
            draw(&mut host, 106, 23);
            pointer(&mut host, Up(Left), target).await;
            assert_eq!(focus(&host), 2);
            assert!(
                host.state.pending_jump.is_none() && host.state.visible_timeline_review().is_none()
            );
            assert_eq!(host.state.composer.text(), "unchanged draft");
        }
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn timeline_pages_walk_prompts_and_require_a_fresh_frame_before_jump_or_preview() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(24);
        host.state.mini_quiet = mini;
        for n in 0..13 {
            row(
                &mut host,
                &format!("saved prompt {n:02} saved"),
                FIRST + n * 60_000,
            );
        }
        let before = host
            .runtime
            .repository
            .load_messages(host.session_id)
            .unwrap();
        host.state.composer.set_text("intact draft");
        seek(&mut host, "saved");
        draw(&mut host, 103, 16);
        assert_eq!(focus(&host), 12);
        for (key, expected) in [
            (KeyCode::PageDown, 2),
            (KeyCode::PageDown, 12),
            (KeyCode::PageUp, 0),
            (KeyCode::PageUp, 10),
            (KeyCode::Home, 12),
            (KeyCode::End, 0),
        ] {
            physical(&mut host, key).await;
            assert_eq!((focus(&host), occurrence(&host)), (expected, 0));
            assert!(host.awaiting_confirmation_frame());
            physical(&mut host, KeyCode::Tab).await;
            physical(&mut host, KeyCode::Enter).await;
            assert!(host.state.visible_timeline_review().is_none());
            assert!(host.state.pending_jump.is_none());
            let page = draw(&mut host, 103, 16);
            assert!(
                page.contains(&format!("saved prompt {expected:02} saved")),
                "{page}"
            );
        }
        host.handle_terminal_event(Event::Resize(20, 6)).await;
        draw(&mut host, 20, 6);
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_jump.is_none());
        preview(&mut host).await;
        draw(&mut host, 96, 21);
        physical(&mut host, KeyCode::Home).await;
        assert_eq!(focus(&host), 0);
        assert_eq!(
            host.state.visible_timeline_review().unwrap().source.message,
            Some(before[0].id)
        );
        physical(&mut host, KeyCode::Esc).await;
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_jump.is_none());
        draw(&mut host, 96, 21);
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.pending_jump, Some(0));
        assert_eq!(host.state.composer.text(), "intact draft");
        assert_eq!(
            host.runtime
                .repository
                .load_messages(host.session_id)
                .unwrap(),
            before
        );
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn find_pages_count_occurrences_and_revalidate_after_reflow_or_replacement() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        host.state.mini_replay = mini.then_some(24);
        host.state.mini_quiet = mini;
        row(&mut host, "hit hit hit", FIRST);
        row(&mut host, &"hit ".repeat(12), FIRST + 60_000);
        host.state.composer.set_text("never send this");
        host.state.open_navigation(false, "hit");
        draw(&mut host, 100, 18);
        for (key, index, at, ordinal) in [
            (KeyCode::PageDown, 1, 10, 11),
            (KeyCode::End, 0, 2, 15),
            (KeyCode::PageUp, 1, 4, 5),
            (KeyCode::Home, 1, 0, 1),
            (KeyCode::End, 0, 2, 15),
        ] {
            physical(&mut host, key).await;
            assert_eq!((focus(&host), occurrence(&host)), (index, at));
            physical(&mut host, KeyCode::Enter).await;
            assert!(host.state.pending_jump.is_none());
            let page = draw(&mut host, 100, 18);
            assert!(page.contains(&format!("{ordinal}/15")), "{page}");
        }
        host.handle_terminal_event(Event::Resize(75, 16)).await;
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_jump.is_none());
        assert!(draw(&mut host, 75, 16).contains("15/15"));
        host.state.transcript[0] = TranscriptEntry::User {
            text: "replaced hit hit hit".into(),
        };
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_jump.is_none());
        assert!(draw(&mut host, 75, 16).contains("15/15"));
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.pending_jump, Some(0));
        assert!(host
            .state
            .find_focus
            .as_ref()
            .and_then(|f| f.resolve(&host.state, host.state.transcript_width))
            .is_some());
        assert_eq!(host.state.composer.text(), "never send this");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn timeline_pages_reject_blurred_stale_and_filtered_out_rows() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host, _) = timeline(&provider, false).await;
    draw(&mut host, 99, 15);
    physical(&mut host, KeyCode::End).await;
    host.handle_terminal_event(Event::Paste("XYZ".into())).await;
    for key in [KeyCode::End, KeyCode::PageUp, KeyCode::Enter, KeyCode::Tab] {
        physical(&mut host, key).await;
        assert!(
            matches!(&host.state.overlay,Overlay::Navigation{matches,..} if matches.is_empty())
        );
    }
    physical(&mut host, KeyCode::Esc).await;
    seek(&mut host, "saved");
    draw(&mut host, 99, 15);
    physical(&mut host, KeyCode::End).await;
    host.handle_terminal_event(Event::FocusLost).await;
    physical(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert!(host.state.pending_jump.is_none());
    assert_eq!(host.state.composer.text(), "unchanged draft");
    host.handle_terminal_event(Event::FocusGained).await;
    draw(&mut host, 99, 15);
    seek(&mut host, "saved");
    physical(&mut host, KeyCode::End).await;
    draw(&mut host, 99, 15);
    host.state.transcript_epoch += 1;
    physical(&mut host, KeyCode::Home).await;
    physical(&mut host, KeyCode::Enter).await;
    assert!(host.state.pending_jump.is_none());
    assert_eq!(host.state.composer.text(), "unchanged draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn timeline_pages_check_window_size_and_repository_revision_and_never_submit_on_blur() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_f, mut host, middle) = timeline(&provider, mini).await;
        draw(&mut host, 94, 19);
        // Dismissing an ordinary list must also consume an already buffered Enter.
        host.handle_terminal_event(Event::FocusLost).await;
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.composer.text(), "unchanged draft");
        host.handle_terminal_event(Event::FocusGained).await;
        draw(&mut host, 94, 19);
        seek(&mut host, "saved");
        draw(&mut host, 94, 19);
        host.handle_terminal_event(Event::Key(KeyEvent::new(KeyCode::End, KeyModifiers::SHIFT)))
            .await;
        assert_eq!(focus(&host), 2);
        physical(&mut host, KeyCode::End).await;
        draw(&mut host, 94, 19);
        host.state
            .check_navigation_screen(ratatui::layout::Size::new(80, 18));
        physical(&mut host, KeyCode::Tab).await;
        physical(&mut host, KeyCode::Enter).await;
        assert!(
            host.state.visible_timeline_review().is_none() && host.state.pending_jump.is_none()
        );
        draw(&mut host, 80, 18);
        host.runtime.repository.save_message(&middle).unwrap();
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_jump.is_none() && host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "unchanged draft");
        draw(&mut host, 80, 18);
        host.state.open_navigation(false, "saved");
        draw(&mut host, 80, 18);
        physical(&mut host, KeyCode::End).await;
        draw(&mut host, 80, 18);
        host.handle_terminal_event(Event::FocusLost).await;
        physical(&mut host, KeyCode::Enter).await;
        assert!(host.state.pending_jump.is_none() && host.state.overlay.is_none());
        assert_eq!(host.state.composer.text(), "unchanged draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

fn point(page: &str, needle: &str) -> (u16, u16) {
    for (y, line) in page.lines().enumerate() {
        if let Some((left, _)) = line.split_once(needle) {
            return (ratatui::text::Span::raw(left).width() as u16, y as u16);
        }
    }
    panic!("missing {needle} in {page}")
}

async fn pointer(host: &mut Host, kind: MouseEventKind, point: (u16, u16)) -> bool {
    host.handle_terminal_event(Event::Mouse(MouseEvent {
        kind,
        column: point.0,
        row: point.1,
        modifiers: KeyModifiers::NONE,
    }))
    .await
}

#[tokio::test]
async fn selecting_a_painted_row_is_inert_until_a_deliberate_keyboard_action() {
    let provider = MockAnthropic::start().await;
    for mini in [false, true] {
        let (_f, mut host, middle) = timeline(&provider, mini).await;
        let id = host.session_id;
        let cursor = host.state.composer.cursor();
        let before = host.runtime.repository.load_messages(id).unwrap();
        assert_eq!(focus(&host), 2);
        let page = draw(&mut host, 106, 23);
        let target = point(&page, "2024-01-02 03:05 UTC");
        assert!(page
            .lines()
            .nth(usize::from(target.1))
            .unwrap()
            .contains("βeta saved"));
        assert_eq!(target.0, point(&page, "2024-01-02 03:04 UTC").0);
        for _ in 0..2 {
            pointer(&mut host, Down(Left), target).await;
            draw(&mut host, 106, 23);
            assert!(pointer(&mut host, Up(Left), target).await);
            assert_eq!(focus(&host), 1);
            physical(&mut host, KeyCode::Tab).await;
            assert!(host.state.visible_timeline_review().is_none());
            assert_eq!(gesture(&mut host, confirm()).await, None);
            assert_eq!(host.state.pending_jump, None);
            let page = draw(&mut host, 106, 23);
            assert_eq!(target, point(&page, "2024-01-02 03:05 UTC"));
        }
        let compact = draw(&mut host, 69, 22);
        assert!(compact.contains("03:05 UTC") && !compact.contains("2024-01-02"));
        let narrow = draw(&mut host, 49, 22);
        assert!(
            !narrow.contains(" UTC") && narrow.contains("βeta saved"),
            "{narrow}"
        );
        preview(&mut host).await;
        assert_eq!(
            host.state.visible_timeline_review().unwrap().source.message,
            Some(middle.id)
        );
        let frame = draw(&mut host, 108, 22);
        assert!(frame.contains("βeta saved") && !frame.contains("03:05 UTC"));
        physical(&mut host, KeyCode::Esc).await;
        physical(&mut host, KeyCode::Enter).await;
        assert_eq!(host.state.pending_jump, Some(1));
        assert_eq!(host.state.composer.text(), "unchanged draft");
        assert_eq!(host.state.composer.cursor(), cursor);
        assert_eq!(host.session_id, id);
        assert_eq!(host.runtime.repository.load_messages(id).unwrap(), before);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn refining_and_broadening_the_filter_preserve_the_actual_prompt() {
    let provider = MockAnthropic::start().await;
    let (_f, mut host, _) = timeline(&provider, false).await;
    physical(&mut host, KeyCode::Down).await;
    assert_eq!(focus(&host), 1);
    for _ in 0..5 {
        physical(&mut host, KeyCode::Backspace).await;
        assert_eq!(focus(&host), 1);
    }
    for ch in "βeta".chars() {
        physical(&mut host, KeyCode::Char(ch)).await;
        assert_eq!(focus(&host), 1);
    }
    for _ in 0..4 {
        physical(&mut host, KeyCode::Backspace).await;
    }
    assert_eq!(focus(&host), 1);
    host.handle_terminal_event(Event::Paste("alpha".into()))
        .await;
    assert_eq!(focus(&host), 0);
    assert_eq!(host.state.composer.text(), "unchanged draft");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_releases_hidden_rows_and_drag_or_modified_clicks_never_select() {
    let provider = MockAnthropic::start().await;
    for change in [
        "none",
        "right",
        "other",
        "blank",
        "query",
        "drag",
        "keyboard",
        "wheel",
        "shift",
        "capture",
        "resize",
        "changed-layout",
        "filter",
        "owner",
        "archive",
        "busy",
        "permission",
    ] {
        let (_f, mut host, _) = timeline(&provider, false).await;
        let original = host.session_id;
        let page = draw(&mut host, 106, 23);
        let target = point(&page, "03:04 UTC");
        let other = point(&page, "03:05 UTC");
        let point = match change {
            "blank" => (target.0, target.1 + 1),
            "query" => (target.0, target.1 - 3),
            _ => target,
        };
        if change != "none" {
            pointer(
                &mut host,
                Down(if change == "right" { Right } else { Left }),
                point,
            )
            .await;
        }
        match change {
            "drag" => {
                pointer(&mut host, Drag(Left), point).await;
            }
            "keyboard" => physical(&mut host, KeyCode::Down).await,
            "wheel" => {
                pointer(&mut host, MouseEventKind::ScrollDown, point).await;
            }
            "capture" => host.state.view.mouse_capture = false,
            "resize" => {
                host.handle_terminal_event(Event::Resize(106, 23)).await;
            }
            "changed-layout" => {
                draw(&mut host, 92, 18);
            }
            "filter" => physical(&mut host, KeyCode::Backspace).await,
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "busy" => host.state.busy = true,
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id: original,
                action: PermissionAction::Read,
                target: "waiting".into(),
                description: None,
            }),
            "archive" => {
                host.runtime
                    .repository
                    .set_session_archived(original, true)
                    .unwrap();
                host.runtime
                    .repository
                    .set_session_archived(original, false)
                    .unwrap();
            }
            _ => {}
        }
        if change == "shift" {
            host.handle_terminal_event(Event::Mouse(MouseEvent {
                kind: Up(Left),
                column: point.0,
                row: point.1,
                modifiers: KeyModifiers::SHIFT,
            }))
            .await;
        } else {
            pointer(
                &mut host,
                Up(Left),
                if change == "other" { other } else { point },
            )
            .await;
        }
        if change == "permission" {
            assert!(host
                .state
                .pending_permission
                .as_ref()
                .unwrap()
                .answered
                .is_none());
        } else {
            assert_eq!(
                focus(&host),
                if matches!(change, "wheel" | "keyboard") {
                    1
                } else {
                    2
                },
                "{change}"
            );
        }
        assert!(host.state.visible_timeline_review().is_none());
        assert_eq!(host.state.pending_jump, None);
        assert_eq!(gesture(&mut host, confirm()).await, None);
        assert_eq!(host.runtime.repository.list_sessions().unwrap().len(), 1);
        assert_eq!(host.state.composer.text(), "unchanged draft");
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn no_clock_for_partial_concealed_duplicate_unknown_or_cross_chat_prompts() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.mini_replay = Some(20);
    host.state.mini_quiet = true;
    host.state.view.fold_prompts = true;
    let id = host.session_id;
    let duplicate = row(&mut host, "same saved", FIRST);
    host.state.load_messages(&[duplicate]);
    row(&mut host, "sk-PLACEHOLDER", FIRST);
    row(
        &mut host,
        "<background-result>hidden</background-result>",
        FIRST,
    );
    row(&mut host, &"folded".repeat(300), FIRST);
    host.state.load_messages(&[
        Message::text(Uuid::new_v4(), Role::User, "wrong chat", FIRST),
        Message::new(
            id,
            Role::User,
            vec![MessagePart::text("partial"), MessagePart::text("part")],
            FIRST,
        ),
    ]);
    host.state.transcript.push(TranscriptEntry::User {
        text: "sent text".into(),
    });
    host.state
        .apply_event(&opencode_core::AgentEvent::SteerInjected {
            session_id: id,
            message_id: Uuid::new_v4(),
            text: "steered text".into(),
        });
    seek(&mut host, "");
    let page = draw(&mut host, 106, 26);
    assert!(
        page.contains("steered text") && page.contains("sent text"),
        "{page}"
    );
    assert!(!page.contains(" UTC") && !page.contains("03:04"));
    for index in 0..host.state.transcript.len() {
        assert!(host.state.timeline_time(index, 86).is_none());
    }
    physical(&mut host, KeyCode::Esc).await;
    host.new_session();
    assert!(host.state.prompt_times.is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn scrolled_timeline_uses_visible_offsets_and_hides_invalid_clock_values() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.view.mouse_capture = true;
    for minute in 0..24 {
        row(
            &mut host,
            &format!("saved row {minute:02}"),
            FIRST + minute * 60_000,
        );
    }
    row(&mut host, "invalid clock", i64::MAX);
    seek(&mut host, "");
    let screen = draw(&mut host, 94, 14);
    let (col, y) = point(&screen, "invalid clock");
    assert!(col > 0 && !screen.lines().nth(usize::from(y)).unwrap().contains(" UTC"));
    assert!(!screen.contains("03:04 UTC"));
    for _ in 0..17 {
        physical(&mut host, KeyCode::Down).await;
    }
    assert_eq!(focus(&host), 7);
    let boundary = draw(&mut host, 94, 14);
    assert!(boundary.contains("saved row 07") && !boundary.contains("03:10 UTC"));
    for _ in 0..2 {
        physical(&mut host, KeyCode::Down).await;
    }
    assert_eq!(focus(&host), 5);
    let screen = draw(&mut host, 94, 14);
    let target = point(&screen, "03:10 UTC");
    let line = screen.lines().nth(usize::from(target.1)).unwrap();
    assert!(line.contains("saved row 06"), "{line}");
    pointer(&mut host, Down(Left), target).await;
    assert!(pointer(&mut host, Up(Left), target).await);
    assert_eq!(focus(&host), 6);
    assert_eq!(host.state.pending_jump, None);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
