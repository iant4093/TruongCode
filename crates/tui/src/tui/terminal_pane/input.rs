//! Encode a physical key for the focused child only. Chat shortcuts and
//! terminal text never enter this path through a generated command.
use crate::tui::{input::altgr_candidate, palette::unsafe_character};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers as Mods};

pub(super) const PASTE_LIMIT: usize = 8192;

/// Never send an Enter, editing control, line separator or a forged paste
/// boundary as part of pasted text, even if the shell enables bracketed paste.
pub(super) fn paste(text: &str, bracketed: bool) -> Option<String> {
    if text.is_empty() || text.len() > PASTE_LIMIT || text.chars().any(unsafe_character) {
        return None;
    }
    Some(if bracketed {
        format!("\x1b[200~{text}\x1b[201~")
    } else {
        text.to_owned()
    })
}

pub(super) fn encode(key: KeyEvent, application: bool, windows: bool) -> Option<String> {
    let mods = key.modifiers;
    if key.kind == KeyEventKind::Release
        || !(mods - (Mods::CONTROL | Mods::ALT | Mods::SHIFT)).is_empty()
    {
        return None;
    }
    let ctrl = mods.contains(Mods::CONTROL);
    let alt = mods.contains(Mods::ALT);
    let shift = mods.contains(Mods::SHIFT);
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let prefix = if alt { "\x1b" } else { "" };
    let cursor = |last: char, keypad: bool| {
        if modifier != 1 {
            format!("\x1b[1;{modifier}{last}")
        } else if keypad {
            format!("\x1bO{last}")
        } else {
            format!("\x1b[{last}")
        }
    };
    let tilde = |n: u8| {
        if modifier == 1 {
            format!("\x1b[{n}~")
        } else {
            format!("\x1b[{n};{modifier}~")
        }
    };
    use KeyCode::*;
    Some(match key.code {
        Char(ch) if unsafe_character(ch) => return None,
        Char(_) if windows && ctrl && alt => altgr_candidate(key, true)?.to_string(),
        Char(ch) if ctrl => {
            let control = match ch.to_ascii_lowercase() {
                'a'..='z' => ch.to_ascii_lowercase() as u8 - b'a' + 1,
                ' ' | '@' | '2' => 0,
                '[' | '3' => 27,
                '\\' | '4' => 28,
                ']' | '5' => 29,
                '^' | '6' => 30,
                '_' | '7' => 31,
                '?' | '8' => 127,
                _ => return None,
            };
            format!("{prefix}{}", char::from(control))
        }
        Char(ch) => format!("{prefix}{ch}"),
        Enter if key.kind == KeyEventKind::Press => format!("{prefix}\r"),
        Tab if !shift => format!("{prefix}\t"),
        BackTab | Tab => "\x1b[Z".to_owned(),
        Esc => format!("{prefix}\x1b"),
        Backspace if ctrl => format!("{prefix}\x08"),
        Backspace => format!("{prefix}\x7f"),
        Up => cursor('A', application),
        Down => cursor('B', application),
        Right => cursor('C', application),
        Left => cursor('D', application),
        Home => cursor('H', application),
        End => cursor('F', application),
        Insert => tilde(2),
        Delete => tilde(3),
        PageUp | PageDown if shift => return None,
        PageUp => tilde(5),
        PageDown => tilde(6),
        F(n @ 1..=4) => cursor(char::from(b'P' + n - 1), true),
        F(n @ 5..=11) => tilde([15, 17, 18, 19, 20, 21, 23][usize::from(n - 5)]),
        // F12 is always an escape hatch to the workbench.
        _ => return None,
    })
}
