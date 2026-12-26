use super::*;
use crossterm::event::KeyEvent;
use ratatui::{backend::TestBackend, Terminal};

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn cuts_wide_graphemes_without_wrapping_into_the_next_result() {
    assert_eq!(visible("ab文cd", 3), (1, "cd"));
    assert_eq!(visible("ab文cd", 4), (0, "cd"));
    assert_eq!(visible("e\u{301}x", 1), (0, "x"));
    assert_eq!(visible("ab👩‍💻cd", 3), (1, "cd"));
    let mut pager = Pager::new(vec!["first-long-overflow".into(), "second".into()]);
    let mut term = Terminal::new(TestBackend::new(9, 3)).unwrap();
    term.draw(|f| draw(f, &mut pager, true)).unwrap();
    let buffer = term.backend().buffer();
    assert_eq!(buffer[(0, 1)].symbol(), "s");
    let _ = pager.handle(key(KeyCode::Right));
    term.draw(|f| draw(f, &mut pager, true)).unwrap();
    assert_eq!(term.backend().buffer()[(0, 1)].symbol(), "n");
    term.resize(Rect::new(0, 0, 1, 1)).unwrap();
    term.draw(|f| draw(f, &mut pager, true)).unwrap();
}

#[test]
fn pages_find_only_in_current_result_and_reset_after_resize() {
    let mut pager = Pager::new(
        (0..60)
            .map(|i| {
                format!(
                    "row {i} {}",
                    if i == 12 || i == 46 {
                        "specific π"
                    } else {
                        "ordinary"
                    }
                )
            })
            .collect(),
    );
    pager.page = 10;
    pager.width = 9;
    let mut advance = |c: KeyCode| assert!(pager.handle(key(c)).is_continue());
    advance(KeyCode::PageDown);
    advance(KeyCode::Char('/'));
    for c in "SPECIFIC Π".chars() {
        advance(KeyCode::Char(c));
    }
    advance(KeyCode::Enter);
    assert_eq!(pager.hits, vec![12, 46]);
    assert_eq!(pager.top, 12);
    assert!(pager.left > 0);
    for (c, want) in [('n', 46), ('n', 12), ('N', 46), ('G', 50)] {
        assert!(pager.handle(key(KeyCode::Char(c))).is_continue());
        assert_eq!(pager.top, want);
    }
    pager.width = 80;
    pager.page = 80;
    pager.clamp();
    assert_eq!((pager.top, pager.left), (0, 0));
    assert!(pager.handle(Event::Paste("q\x03".into())).is_continue());
    assert!(pager.handle(key(KeyCode::Char('/'))).is_continue());
    assert!(pager.handle(key(KeyCode::Char('q'))).is_continue());
    assert!(pager.handle(key(KeyCode::Esc)).is_continue());
    assert_eq!(pager.handle(key(KeyCode::Char('q'))), ControlFlow::Break(0));
}
