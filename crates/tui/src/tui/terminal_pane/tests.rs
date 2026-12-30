use super::*;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{backend::TestBackend, Terminal};

fn menu(count: usize) -> (Panel, impl Sized) {
    let mut panel = Panel::default();
    let mut receivers = Vec::new();
    for _ in 0..count {
        let (session, receiver) = Session::fixture();
        panel.sessions.push(session);
        receivers.push(receiver);
    }
    panel.poll();
    panel.switch(Mode::Menu);
    (panel, receivers)
}

fn pointer(kind: MouseEventKind, point: Position) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column: point.x,
        row: point.y,
        modifiers: KeyModifiers::NONE,
    })
}

fn choice(panel: &Panel, index: u16) -> Position {
    let rows = panel.menu.as_ref().unwrap().rows;
    assert!(index < rows.height);
    Position::new(rows.x + 2, rows.y + index)
}

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

#[test]
fn empty_terminal_picker_arms_only_the_painted_new_row_and_disarms_on_resize_or_focus() {
    let (mut panel, _receivers) = menu(0);
    let window = Window::new(44, 12);
    assert_eq!(panel.input(&key(KeyCode::Enter), window), Intent::Taken);
    let text = paint_panel(&mut panel, window);
    assert!(text.contains("› + New terminal") && text.contains("n New"));
    for absent in [
        "Close",
        "1–4",
        "Scroll",
        "Active",
        "OPEN",
        "Working directory",
    ] {
        assert!(!text.contains(absent), "{text}");
    }
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        let next = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
        assert_eq!(panel.input(&Event::Key(next), window), Intent::Taken);
    }
    let row = choice(&panel, 0);
    assert_eq!(panel.input(&pointer(DOWN, row), window), Intent::Taken);
    let tiny = Window::new(31, 7);
    assert_eq!(panel.input(&Event::Resize(31, 7), tiny), Intent::Pass);
    assert!(paint_panel(&mut panel, tiny).contains("Enlarge"));
    assert_eq!(panel.input(&key(KeyCode::Char('n')), tiny), Intent::Taken);
    paint_panel(&mut panel, window);
    assert_eq!(panel.input(&pointer(UP, row), window), Intent::Taken);
    assert_eq!(panel.input(&pointer(DOWN, row), window), Intent::Taken);
    assert_eq!(panel.input(&pointer(UP, row), window), Intent::New);
    assert_eq!(panel.input(&key(KeyCode::Enter), window), Intent::Taken);
    assert!(panel.waiting());
    assert!(panel.sessions.is_empty() && panel.prepared.is_none());
    assert_eq!(panel.input(&Event::FocusLost, window), Intent::Pass);
    assert!(!panel.visible());
}

#[tokio::test]
async fn terminal_list_only_selects_a_fully_painted_row_and_new_only_requests_review() {
    let w = Window::new(84, 20);
    let (mut panel, _receivers) = menu(2);
    assert!(paint_panel(&mut panel, w).contains("+ New terminal"));
    panel.input(&key(KeyCode::Up), w);
    assert_eq!(panel.selected, 2);
    assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::Taken);
    assert_eq!(panel.mode, Mode::Menu);
    assert!(paint_panel(&mut panel, w).contains("› + New terminal"));
    panel.input(&key(KeyCode::Char('x')), w);
    assert_eq!(panel.mode, Mode::Menu);
    assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::New);
    assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::Taken);
    assert!(panel.waiting());
    assert_eq!(panel.sessions.len(), 2);
    assert_eq!(panel.active, 0);
    assert!(panel.prepared.is_none());
    assert!(panel.shutdown().await);

    let (mut full, _receivers) = menu(LIMIT);
    let screen = paint_panel(&mut full, w);
    assert!(!screen.contains("+ New terminal"));
    assert_eq!(full.input(&key(KeyCode::Char('n')), w), Intent::Taken);
    full.input(&key(KeyCode::Up), w);
    assert_eq!(full.selected, LIMIT - 1);
    paint_panel(&mut full, w);
    full.input(&key(KeyCode::Enter), w);
    assert!(full.focused());
    assert_eq!(full.active, LIMIT - 1);
    assert!(full.shutdown().await);
}

#[tokio::test]
async fn menu_hover_and_exact_click_preserve_focus_until_release_and_never_approve() {
    for w in [Window::new(44, 12), Window::new(130, 26)] {
        let (mut panel, _receivers) = menu(2);
        paint_panel(&mut panel, w);
        let second = choice(&panel, 1);
        panel.input(&pointer(MouseEventKind::Moved, second), w);
        assert_eq!((panel.active, panel.selected), (0, 1));
        assert_eq!(panel.input(&pointer(UP, second), w), Intent::Taken);
        assert_eq!(panel.mode, Mode::Menu);
        panel.input(&pointer(DOWN, second), w);
        assert_eq!(panel.active, 0);
        assert!(paint_panel(&mut panel, w).contains("› 2"));
        assert_eq!(panel.input(&pointer(UP, second), w), Intent::Taken);
        assert!(panel.focused() && panel.waiting());
        assert_eq!(panel.active, 1);
        assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::Taken);
        panel.command(Some("list")).unwrap();
        paint_panel(&mut panel, w);
        let new = choice(&panel, 2);
        assert_eq!(panel.input(&pointer(DOWN, new), w), Intent::Taken);
        assert_eq!(panel.input(&pointer(UP, new), w), Intent::New);
        assert_eq!(panel.input(&pointer(UP, new), w), Intent::Taken);
        assert_eq!(panel.sessions.len(), 2);
        assert_eq!(panel.active, 1);
        assert!(panel.prepared.is_none());
        assert!(panel.shutdown().await);
    }
}

#[tokio::test]
async fn terminal_list_rejects_interrupted_pointer_gestures_and_expired_rows() {
    let w = Window::new(90, 22);
    let (mut panel, _receivers) = menu(2);
    paint_panel(&mut panel, w);
    let second = choice(&panel, 1);
    let first = choice(&panel, 0);
    let new = choice(&panel, 2);
    for interruption in [
        pointer(UP, first),
        pointer(MouseEventKind::Drag(MouseButton::Left), new),
        pointer(MouseEventKind::Moved, Position::new(0, 0)),
        key(KeyCode::Down),
        Event::Paste("CLOSE".into()),
        Event::Resize(w.width, w.height),
    ] {
        panel.input(&pointer(DOWN, second), w);
        panel.input(&interruption, w);
        paint_panel(&mut panel, w);
        assert_eq!(panel.input(&pointer(UP, second), w), Intent::Taken);
        assert_eq!((panel.active, &panel.mode), (0, &Mode::Menu));
    }
    panel.input(&pointer(DOWN, second), w);
    assert!(panel.sessions[1].close().unwrap().await.unwrap());
    assert_eq!(panel.input(&pointer(UP, second), w), Intent::Taken);
    assert!(panel.waiting());
    assert_eq!(panel.active, 0);
    paint_panel(&mut panel, w);
    panel.input(&pointer(DOWN, new), w);
    let small = Window::new(20, 6);
    assert!(paint_panel(&mut panel, small).contains("Enlarge"));
    assert!(panel.menu.is_none());
    assert_eq!(panel.input(&pointer(UP, new), small), Intent::Taken);
    paint_panel(&mut panel, w);
    panel.input(&pointer(DOWN, new), w);
    panel.input(&Event::FocusLost, w);
    assert!(!panel.visible());
    assert_eq!(panel.input(&pointer(UP, new), w), Intent::Taken);
    assert!(panel.shutdown().await);
}

#[tokio::test]
async fn cancelled_and_confirmed_close_reviews_target_only_the_highlighted_terminal() {
    let w = Window::new(130, 26);
    let (mut panel, _receivers) = menu(3);
    panel.command(Some("3")).unwrap();
    for confirm in [false, true] {
        panel.command(Some("list")).unwrap();
        paint_panel(&mut panel, w);
        panel.input(&key(KeyCode::Up), w);
        panel.input(&key(KeyCode::Char('x')), w);
        assert_eq!(panel.mode, Mode::Menu);
        paint_panel(&mut panel, w);
        panel.input(&key(KeyCode::Char('x')), w);
        assert!(paint_panel(&mut panel, w).contains("Terminal 2 · sh"));
        assert_eq!(panel.active, 2);
        if !confirm {
            panel.input(&key(KeyCode::Esc), w);
            assert!(!panel.visible());
            assert_eq!((panel.active, panel.sessions.len()), (2, 3));
            continue;
        }
        enter(&mut panel, w, "CLOSE");
        panel.input(&key(KeyCode::Enter), w);
        assert_eq!(panel.sessions.len(), 3);
        assert!(paint_panel(&mut panel, w).contains("CLOSE  ↵"));
        panel.input(&key(KeyCode::Enter), w);
        assert_eq!(panel.mode, Mode::Menu);
        assert_eq!(
            (panel.active, panel.selected, panel.sessions.len()),
            (1, 1, 2)
        );
    }
    assert!(panel.shutdown().await);
}

#[tokio::test]
async fn docked_focus_round_trip_requires_a_new_frame_in_both_directions() {
    let w = Window::new(130, 26);
    let (mut panel, _receivers) = menu(2);
    panel.command(Some("2")).unwrap();
    assert!(paint_panel(&mut panel, w).contains("F3 Chat"));
    let focus = key(KeyCode::F(3));
    assert_eq!(panel.input(&focus, w), Intent::Taken);
    assert_eq!(panel.input(&focus, w), Intent::Taken);
    assert_eq!(panel.mode, Mode::Docked);
    assert!(paint_panel(&mut panel, w).contains("F3 Terminal"));
    assert_eq!(panel.input(&focus, w), Intent::Taken);
    assert_eq!(panel.input(&focus, w), Intent::Taken);
    assert!(panel.focused());
    assert_eq!(panel.active, 1);
    assert!(panel.shutdown().await);
}

#[tokio::test]
async fn navigating_then_dismissing_a_terminal_list_does_not_switch_shells() {
    let window = Window::new(130, 26);
    let (mut panel, _receivers) = menu(2);
    assert!(paint_panel(&mut panel, window).contains("Local terminals"));
    panel.input(&key(KeyCode::Down), window);
    paint_panel(&mut panel, window);
    panel.input(&key(KeyCode::Esc), window);
    assert!(!panel.visible());
    paint_panel(&mut panel, window);
    assert_eq!(panel.command(None), Ok(false));
    let screen = paint_panel(&mut panel, window);
    assert!(panel.focused() && screen.contains("Terminal 1"), "{screen}");
    assert_eq!(panel.active, 0);
    assert!(panel.shutdown().await);
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub(super) fn paint_panel(panel: &mut Panel, window: Window) -> String {
    let mut terminal = Terminal::new(TestBackend::new(window.width, window.height)).unwrap();
    terminal.draw(|frame| panel.paint(frame, false)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|x| x.symbol())
        .collect()
}

fn enter(panel: &mut Panel, window: Window, text: &str) {
    for ch in text.chars() {
        assert_eq!(panel.input(&key(KeyCode::Char(ch)), window), Intent::Taken);
    }
}

#[test]
fn fresh_physical_confirmation_needs_both_a_review_and_an_enter_frame() {
    let w = Window::new(90, 26);
    let mut panel = Panel::default();
    panel.switch(Mode::Open);
    enter(&mut panel, w, "OPEN");
    assert_eq!(panel.typed, 0);
    // An incomplete or expired review must never arm.
    assert!(paint_panel(&mut panel, w).contains("Enlarge"));
    assert!(!panel.armed);
    // Simulate a complete frame with exact path and warning.
    panel.armed = true;
    panel.input(&Event::Paste("OPEN".into()), w);
    assert_eq!(panel.typed, 0);
    let repeated =
        KeyEvent::new_with_kind(KeyCode::Char('O'), KeyModifiers::NONE, KeyEventKind::Repeat);
    panel.input(&Event::Key(repeated), w);
    assert_eq!(panel.typed, 0);
    enter(&mut panel, w, "OPEN");
    assert_eq!(panel.typed, 4);
    assert!(panel.waiting());
    assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::Taken);
    panel.barrier = false;
    panel.armed = true;
    assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::Open);
    assert_eq!(
        panel.input(&key(KeyCode::Enter), Window::new(91, 26)),
        Intent::Taken
    );
    assert_eq!(panel.typed, 0);
    assert_eq!(panel.input(&Event::FocusLost, w), Intent::Pass);
    assert!(!panel.visible());
    assert!(panel.private());
    assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::Taken);
    paint_panel(&mut panel, w);
    assert!(!panel.private());
    assert_eq!(panel.input(&key(KeyCode::Enter), w), Intent::Pass);
}

#[test]
fn shell_requests_are_inert_until_review_and_never_accept_commands() {
    let mut panel = Panel::default();
    assert_eq!(panel.command(None), Ok(true));
    for shell in opencode_tools::terminal::allowed_shell_ids() {
        assert_eq!(panel.command(Some(shell)), Ok(true));
    }
    for bad in [
        "open", "sh -c ls", "zsh\npwd", "/bin/sh", "-x", "0", "list", "close", "1",
    ] {
        assert!(panel.command(Some(bad)).is_err());
    }
    assert!(!panel.bound());
    assert!(!panel.private());
    assert!(panel.sessions.is_empty());
}

#[test]
fn wide_chat_and_terminal_share_no_cells_and_a_small_view_never_arms() {
    let mut panel = Panel::default();
    panel.switch(Mode::Focused);
    for w in [112, 113, 160, 480, 900] {
        let area = Rect::new(0, 0, w, 25);
        let chat = panel.chat_area(area);
        assert!(!panel.exclusive(area));
        assert_eq!(chat.right(), paint::pane(area).x);
        assert!(chat.right() < paint::body(area).x);
        assert_eq!(paint::pane(area).right(), area.right());
    }
    let w = Window::new(16, 4);
    assert!(panel.exclusive(Rect::new(0, 0, w.width, w.height)));
    assert!(paint_panel(&mut panel, w).contains("F12"));
    assert!(!panel.armed);
    assert_eq!(panel.input(&key(KeyCode::F(12)), w), Intent::Taken);
    assert!(!panel.visible());
}

#[test]
fn terminal_selector_and_debug_never_retain_a_review_or_typeahead() {
    let w = Window::new(90, 22);
    let mut panel = Panel::default();
    panel.switch(Mode::Menu);
    assert!(paint_panel(&mut panel, w).contains("Local terminals"));
    assert_eq!(panel.input(&key(KeyCode::Char('n')), w), Intent::New);
    panel.switch(Mode::Close);
    assert_eq!(panel.word(), "CLOSE");
    assert!(!format!("{panel:?}").contains("typed"));
    panel.input(&key(KeyCode::Esc), w);
    assert!(!panel.visible());
    assert!(panel.waiting());
    assert_eq!(
        panel.input(&Event::Paste("secret".into()), w),
        Intent::Taken
    );
}

#[tokio::test]
async fn terminal_menu_keys_require_a_fresh_visible_row_and_leave_review_alone() {
    let w = Window::new(82, 24);
    let (mut panel, _receivers) = menu(2);
    let map=serde_json::from_str(r#"{"composer.terminal.up":"f3","composer.terminal.down":"f4","composer.terminal.select":"f6"}"#).unwrap();
    let original = paint_panel(&mut panel, w);
    assert!(original.contains("↑↓ Move") && original.contains("Enter / click"));
    panel.sync_menu_keys(&map);
    assert_eq!(panel.input(&key(KeyCode::F(4)), w), Intent::Taken);
    assert_eq!(panel.selected, 0);
    let updated = paint_panel(&mut panel, w);
    assert!(
        updated.contains("F3/F4 Move") && updated.contains("F6 / click"),
        "{updated}"
    );
    for code in [
        KeyCode::Down,
        KeyCode::Char('j'),
        KeyCode::Up,
        KeyCode::Char('k'),
        KeyCode::Enter,
    ] {
        panel.input(&key(code), w);
        assert_eq!(panel.selected, 0);
        assert_eq!(panel.mode, Mode::Menu);
    }
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        panel.input(
            &Event::Key(KeyEvent::new_with_kind(
                KeyCode::F(4),
                KeyModifiers::NONE,
                kind,
            )),
            w,
        );
        assert_eq!(panel.selected, 0);
    }
    panel.input(&key(KeyCode::F(4)), w);
    assert_eq!(panel.selected, 1);
    assert_eq!(panel.input(&key(KeyCode::F(6)), w), Intent::Taken);
    assert_eq!(panel.mode, Mode::Menu);
    paint_panel(&mut panel, w);
    panel.input(&key(KeyCode::F(3)), w);
    panel.input(&key(KeyCode::F(3)), w);
    assert_eq!(panel.selected, 2);
    paint_panel(&mut panel, w);
    assert_eq!(panel.input(&key(KeyCode::F(6)), w), Intent::New);
    assert!(panel.prepared.is_none());
    assert_eq!(panel.sessions.len(), 2);
    assert_eq!(panel.input(&key(KeyCode::F(6)), w), Intent::Taken);
    assert!(panel.shutdown().await);
}

#[tokio::test]
async fn terminal_menu_keys_can_be_disabled_without_disabling_mouse_or_slots() {
    let w = Window::new(82, 24);
    let (mut panel, _receivers) = menu(2);
    panel.sync_menu_keys(&serde_json::from_str(r#"{"keybinds":{"composer.terminal.up":false,"composer.terminal.down":false,"composer.terminal.select":false}}"#).unwrap());
    let screen = paint_panel(&mut panel, w);
    assert!(screen.contains("Click") && !screen.contains("Enter / click"));
    for code in [
        KeyCode::Down,
        KeyCode::Up,
        KeyCode::Enter,
        KeyCode::Char('j'),
        KeyCode::Char('k'),
    ] {
        panel.input(&key(code), w);
        assert_eq!(panel.mode, Mode::Menu);
        assert_eq!(panel.selected, 0);
    }
    panel.input(&key(KeyCode::Char('2')), w);
    assert_eq!(panel.mode, Mode::Focused);
    assert_eq!(panel.active, 1);
    assert!(panel.shutdown().await);
}
