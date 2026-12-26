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
fn terminal_graphemes_keep_each_cluster_in_one_cell_and_position_the_cursor() {
    let mut bad = Vec::new();
    for cluster in [
        "e\u{301}",
        "表",
        "🙂",
        "⚙︎",
        "♥️",
        "1️⃣",
        "🇻🇳",
        "✌🏾",
        "👍🏽",
        "👩‍💻",
        "👨‍👩‍👧‍👦",
        "🏳️‍🌈",
    ] {
        let width = ratatui::text::Span::raw(cluster).width() as u16;
        for split in [false, true] {
            let mut s = small();
            let data = format!("a\x1b[31m{cluster}\x1b[m!");
            for chunk in data.as_bytes().chunks(if split { 1 } else { data.len() }) {
                s.process(chunk);
            }
            let mut term = draw(&s, 32, 5, false);
            let pos = term.get_cursor_position().unwrap();
            let row = term.backend().buffer();
            if row[(3, 1)].symbol() != cluster
                || row[(3 + width, 1)].symbol() != "!"
                || row[(3, 1)].fg != Color::Indexed(1)
                || pos.x != 4 + width
                || pos.y != 1
            {
                let cells: Vec<_> = (2..13).map(|x| row[(x, 1)].symbol()).collect();
                bad.push(format!(
                    "{cluster:?} width {width}, split={split}, cursor={pos:?}, cells={cells:?}"
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn terminal_graphemes_wrap_once_and_respect_ansi_addressing_and_erasure() {
    for cluster in ["👩‍💻", "👨‍👩‍👧‍👦", "🇻🇳", "✌🏾", "👍🏽", "🏳️‍🌈", "👩‍❤️‍💋‍👩", "🧑🏻‍🤝‍🧑🏿"]
    {
        let mut s = small();
        s.process(b"\x1b[1;32H");
        for c in cluster.chars() {
            s.process(c.to_string().as_bytes());
            // Repaint even between parts of the same grapheme.
            draw(&s, 32, 5, false);
        }
        let mut tail = draw(&s, 32, 5, false);
        assert_eq!(tail.backend().buffer()[(2, 2)].symbol(), cluster);
        let pos = tail.get_cursor_position().unwrap();
        assert_eq!((pos.x, pos.y), (4, 2));
        s.process(b"Z\x1b[2;3HQ");
        let term = draw(&s, 32, 5, false);
        assert_eq!(term.backend().buffer()[(2, 2)].symbol(), cluster);
        assert_eq!(term.backend().buffer()[(4, 2)].symbol(), "Q");
        let plain = draw(&s, 32, 5, true);
        assert_eq!(plain.backend().buffer()[(2, 2)].symbol(), cluster);
        assert_eq!(plain.backend().buffer()[(2, 2)].fg, Theme::default().text);
        assert!(!visible(&term).contains('Z'));
        s.process(b"\x1b[2;1H\x1b[2X");
        let cleared = draw(&s, 32, 5, false);
        assert!(!visible(&cleared).contains(cluster));
        assert_eq!(cleared.backend().buffer()[(4, 2)].symbol(), "Q");
        s.process(b"\x1b[3;16H");
        s.process(cluster.as_bytes());
        let clipped = draw(&s, 16, 5, false);
        assert_eq!(clipped.backend().buffer()[(17, 3)].symbol(), " ");
        assert_eq!(clipped.backend().buffer()[(18, 3)].symbol(), " ");
        assert!(visible(&draw(&s, 32, 5, false)).contains(cluster));
    }
}

#[test]
fn terminal_graphemes_are_identical_across_all_byte_splits_and_opaque_controls() {
    let input = "\x1b]0;SECRET 👩‍💻\x07\x1b]52;c;PRIVATE 🇻🇳\x1b\\\x1bPqNOPE 👍🏽\x1b\\\x1b[32m👩‍💻\x1b[0m🇻🇳e\u{301}表➕︎👍🏽";
    let mut full = small();
    full.process(input.as_bytes());
    let mut expected = draw(&full, 32, 5, false);
    let pos = expected.get_cursor_position().unwrap();
    let text = visible(&expected);
    assert!(!text.contains("SECRET") && !text.contains("PRIVATE") && !text.contains("NOPE"));
    assert_eq!(expected.backend().buffer()[(2, 1)].symbol(), "👩‍💻");
    assert_eq!(expected.backend().buffer()[(2, 1)].fg, Color::Indexed(2));
    assert_eq!(expected.backend().buffer()[(4, 1)].symbol(), "🇻🇳");
    assert_eq!(expected.backend().buffer()[(6, 1)].symbol(), "e\u{301}");
    assert_eq!(expected.backend().buffer()[(7, 1)].symbol(), "表");
    assert_eq!(expected.backend().buffer()[(9, 1)].symbol(), "➕︎");
    assert_eq!(expected.backend().buffer()[(10, 1)].symbol(), "👍🏽");
    assert_eq!((pos.x, pos.y), (12, 1));
    for split in 0..=input.len() {
        let mut s = small();
        s.process(&input.as_bytes()[..split]);
        draw(&s, 32, 5, false);
        s.process(&input.as_bytes()[split..]);
        let mut term = draw(&s, 32, 5, false);
        assert_eq!(term.get_cursor_position().unwrap(), pos, "split {split}");
        assert_eq!(
            term.backend().buffer(),
            expected.backend().buffer(),
            "split {split}"
        );
    }
}

#[test]
fn terminal_graphemes_survive_scrollback_alt_screen_and_private_literal_markers() {
    let mut s = small();
    let forged = "\u{3e469}\u{32b}\u{365}\u{36f}";
    let literal = "\u{10e444}\u{301}\u{36f}";
    for b in format!("{forged}{literal} 🇻🇳\r\n👩‍💻").bytes() {
        s.process(&[b]);
    }
    let first = draw(&s, 32, 5, false);
    assert_eq!(first.backend().buffer()[(2, 1)].symbol(), forged);
    assert_eq!(first.backend().buffer()[(4, 1)].symbol(), literal);
    assert_eq!(first.backend().buffer()[(2, 2)].symbol(), "👩‍💻");
    s.process(b"\x1b[?1049h\x1b[H");
    s.process(forged.as_bytes());
    let alternate = draw(&s, 32, 5, false);
    assert_eq!(alternate.backend().buffer()[(2, 1)].symbol(), forged);
    assert!(!visible(&alternate).contains("👩‍💻"));
    s.process(b"\x1b[?1049l\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6");
    s.scroll(20);
    assert!(s.offset() > 0);
    let past = draw(&s, 32, 5, false);
    assert_eq!(past.backend().buffer()[(2, 1)].symbol(), forged);
    assert_eq!(past.backend().buffer()[(2, 2)].symbol(), "👩‍💻");
    s.follow();
    assert!(!visible(&draw(&s, 32, 5, false)).contains("👩‍💻"));
}

#[test]
fn terminal_graphemes_do_not_turn_raw_combining_suffixes_or_malformed_input_into_glyphs() {
    let forged = "👩\u{36f}\u{32b}\u{365}\u{36f}";
    for raw in [
        forged,
        "⬜\u{36f}\u{36e}\u{304}\u{33f}\u{314}\u{36f}",
        "◻\u{36f}\u{36f}",
        "\u{3e469}\u{32b}\u{365}\u{36f}",
    ] {
        let mut s = small();
        for b in raw.bytes() {
            s.process(&[b]);
        }
        assert_eq!(
            draw(&s, 32, 5, false).backend().buffer()[(2, 1)].symbol(),
            raw
        );
    }
    for lead in [
        b"\xf0".as_slice(),
        b"\xf4\x8f\xbf",
        b"\xe0\x80",
        b"\xff",
        b"\x1b[2J",
    ] {
        let input = [lead, forged.as_bytes(), b"OK"].concat();
        for split in 1..=input.len() {
            let mut s = small();
            for chunk in input.chunks(split) {
                s.process(chunk);
            }
            let term = draw(&s, 32, 5, false);
            let image = visible(&term);
            assert!(
                !image.contains("👩‍💻") && image.contains("OK"),
                "{lead:?} split {split}"
            );
        }
    }
    let mut s = small();
    s.process("👩‍💻\x1b[b\u{304}\u{36f}".as_bytes());
    let term = draw(&s, 32, 5, false);
    assert_eq!(term.backend().buffer()[(2, 1)].symbol(), "👩‍💻");
    assert_eq!(term.backend().buffer()[(4, 1)].symbol(), "👩\u{304}\u{36f}");
    assert!(!visible(&term).contains("👩🏿"));
    let mut repeated = small();
    repeated.process("👩‍💻\x1b[b\u{36f}\u{304}\u{36f}\r\n\u{3e469}\x1b[b".as_bytes());
    let term = draw(&repeated, 32, 5, false);
    assert_eq!(
        term.backend().buffer()[(4, 1)].symbol(),
        "👩\u{36f}\u{304}\u{36f}"
    );
    assert!(!visible(&term).contains("👩🏿"));
    assert_eq!(term.backend().buffer()[(2, 2)].symbol(), "\u{3e469}");
    assert_eq!(term.backend().buffer()[(4, 2)].symbol(), "\u{3e469}");
}

#[test]
fn terminal_graphemes_resize_mid_sequence_and_keep_long_control_payloads_opaque() {
    let mut s = small();
    s.process("👩".as_bytes());
    assert!(visible(&draw(&s, 32, 5, false)).contains("👩"));
    s.resize(Size::fit(Rect::new(0, 0, 24, 4)).unwrap());
    s.process("\u{200d}💻!".as_bytes());
    let term = draw(&s, 24, 4, false);
    assert_eq!(term.backend().buffer()[(2, 1)].symbol(), "👩‍💻");
    assert_eq!(term.backend().buffer()[(4, 1)].symbol(), "!");
    for prefix in ["\x1b]52;c;", "\x1b]0;", "\x1bPq"] {
        let input = format!(
            "{prefix}{}PRIVATE 👩‍💻\x1b\\\x1b[4;1H👍🏽X",
            "opaque_".repeat(900)
        );
        for n in [1, 63, 64, 65, 4096, input.len()] {
            let mut s = small();
            for block in input.as_bytes().chunks(n) {
                s.process(block);
            }
            let term = draw(&s, 32, 5, false);
            let text = visible(&term);
            assert!(!text.contains("PRIVATE") && !text.contains("opaque") && !text.contains("👩‍💻"));
            assert_eq!(term.backend().buffer()[(2, 4)].symbol(), "👍🏽");
            assert_eq!(term.backend().buffer()[(4, 4)].symbol(), "X");
        }
    }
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
