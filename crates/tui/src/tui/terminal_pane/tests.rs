use super::*;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{backend::TestBackend, Terminal};

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn paint_panel(panel: &mut Panel, window: Window) -> String {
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
