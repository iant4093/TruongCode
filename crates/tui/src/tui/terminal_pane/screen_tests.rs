use super::{
    input,
    screen::{Screen, Size},
};
use crate::tui::theme::Theme;
use crossterm::event::{KeyCode as Key, KeyEvent, KeyEventKind, KeyModifiers as Mods};
use ratatui::{
    backend::TestBackend,
    layout::Rect,
    style::{Color, Modifier},
    Terminal,
};

fn small() -> Screen {
    Screen::new(Size::fit(Rect::new(0, 0, 32, 5)).unwrap())
}

fn draw(screen: &Screen, width: u16, height: u16, mono: bool) -> Terminal<TestBackend> {
    let mut term = Terminal::new(TestBackend::new(width + 4, height + 2)).unwrap();
    term.draw(|frame| {
        let area = Rect::new(2, 1, width, height);
        screen.paint(frame, area, &Theme::default(), true, mono);
    })
    .unwrap();
    term
}
fn visible(term: &Terminal<TestBackend>) -> String {
    term.backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect()
}

#[test]
fn terminal_surface_filters_requests_and_preserves_split_sgr_and_unicode() {
    let mut s = small();
    for b in "\x1b]0;PRIVATE_TITLE\x07\x1b]52;c;PRIVATE_CLIPBOARD\x1b\\\x1b[1;38;2;38;41;72m表🙂é\x1b[0m ready\u{202e}".as_bytes() {
        s.process(&[*b]);
    }
    let term = draw(&s, 32, 5, false);
    let text = visible(&term);
    assert!(text.contains("表") && text.contains("🙂") && text.contains("ready"));
    assert!(!text.contains("PRIVATE") && !text.contains('\x1b') && !text.contains('\u{202e}'));
    let cell = &term.backend().buffer()[(2, 1)];
    assert_eq!(cell.fg, Color::Rgb(38, 41, 72));
    assert!(cell.modifier.contains(Modifier::BOLD));
    assert_eq!(
        draw(&s, 32, 5, true).backend().buffer()[(2, 1)].fg,
        Theme::default().text
    );
}

#[test]
fn terminal_surface_reflows_clips_wide_cells_and_never_leaves_its_area() {
    assert!(Size::fit(Rect::new(0, 0, 15, 3)).is_none());
    assert!(Size::fit(Rect::new(0, 0, 16, 2)).is_none());
    let capped = Size::fit(Rect::new(0, 0, u16::MAX, u16::MAX)).unwrap();
    assert_eq!((capped.cols.get(), capped.rows.get()), (240, 100));
    let mut s = small();
    s.process("123456789012345表".as_bytes());
    let narrow = draw(&s, 16, 5, false);
    assert!(!visible(&narrow).contains('表'));
    assert_eq!(narrow.backend().buffer()[(18, 1)].symbol(), " ");
    assert!(visible(&draw(&s, 32, 5, false)).contains("表"));
    s.resize(Size::fit(Rect::new(0, 0, 21, 4)).unwrap());
    s.process(b"\x1b[4;21HX");
    let term = draw(&s, 21, 4, false);
    assert_eq!(term.backend().buffer()[(22, 4)].symbol(), "X");
    assert_eq!(term.backend().buffer()[(23, 4)].symbol(), " ");
    s.process(b"\x1b[?25l");
    assert!(visible(&draw(&s, 21, 4, false)).contains("X"));
}

#[test]
fn terminal_surface_scrollback_stays_bounded_and_separate_from_the_alternate_screen() {
    let mut s = small();
    for n in 0..1024 {
        s.process(format!("row-{n:04}\r\n").as_bytes());
    }
    assert!(visible(&draw(&s, 32, 5, false)).contains("row-1023"));
    s.scroll(5000);
    assert_eq!(s.offset(), 800);
    let past = visible(&draw(&s, 32, 5, false));
    assert!(!past.contains("row-0000") && !past.contains("row-1023"));
    s.scroll(-1);
    assert_eq!(s.offset(), 799);
    s.follow();
    assert_eq!(s.offset(), 0);
    s.process(b"\x1b[?1049h\x1b[?1h\x1b[?2004h\x1b[HINSIDE");
    s.scroll(100);
    assert!(s.application_cursor() && s.bracketed_paste());
    assert_eq!(s.offset(), 0);
    let alternate = visible(&draw(&s, 32, 5, false));
    assert!(alternate.contains("INSIDE") && !alternate.contains("row-"));
    s.process(b"\x1b[?1049l\x1b[?1l\x1b[?2004l");
    assert!(!s.application_cursor() && !s.bracketed_paste());
    assert!(visible(&draw(&s, 32, 5, false)).contains("row-1023"));
}

#[test]
fn terminal_keystrokes_preserve_control_arrow_and_altgr_semantics() {
    for (code, mods, app, windows, expected) in [
        (Key::Left, Mods::empty(), true, false, Some("\x1bOD")),
        (Key::Up, Mods::empty(), false, true, Some("\x1b[A")),
        (Key::Right, Mods::CONTROL, false, false, Some("\x1b[1;5C")),
        (Key::Char('c'), Mods::CONTROL, false, false, Some("\x03")),
        (Key::Char('λ'), Mods::empty(), false, false, Some("λ")),
        (
            Key::Char('@'),
            Mods::CONTROL | Mods::ALT,
            false,
            true,
            Some("@"),
        ),
        (Key::Char('b'), Mods::ALT, false, false, Some("\x1bb")),
        (Key::BackTab, Mods::SHIFT, false, true, Some("\x1b[Z")),
        (Key::F(3), Mods::empty(), false, false, Some("\x1bOR")),
        (Key::F(12), Mods::empty(), false, false, None),
        (Key::PageUp, Mods::SHIFT, false, false, None),
        (Key::Enter, Mods::empty(), false, false, Some("\r")),
        (Key::Char('\x1b'), Mods::empty(), false, false, None),
    ] {
        assert_eq!(
            input::encode(KeyEvent::new(code, mods), app, windows).as_deref(),
            expected
        );
    }
    for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
        assert!(input::encode(
            KeyEvent::new_with_kind(Key::Enter, Mods::empty(), kind),
            false,
            false
        )
        .is_none());
    }
}

#[test]
fn terminal_paste_rejects_submission_and_control_sequences_in_both_modes() {
    for bracketed in [false, true] {
        for unsafe_text in [
            "",
            "ok\rsecond",
            "ok\nsecond",
            "\x1b[201~",
            "\u{2028}",
            "unseen\u{2069}",
            "\t",
            &"A".repeat(input::PASTE_LIMIT + 1),
        ] {
            assert!(input::paste(unsafe_text, bracketed).is_none());
        }
    }
    assert_eq!(
        input::paste("text ✓", true).as_deref(),
        Some("\x1b[200~text ✓\x1b[201~")
    );
    assert_eq!(input::paste("text", false).as_deref(), Some("text"));
}
