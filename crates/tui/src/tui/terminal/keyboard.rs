//! Kitty keyboard flags are scoped to one live screen. Only pop the
//! level we pushed. Never query stdin or consume a terminal reply while
//! the application input thread owns it.
use crossterm::{
    event::{
        KeyboardEnhancementFlags as Flags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
};
use std::{
    io::{self, IsTerminal, Write},
    sync::atomic::{AtomicBool, Ordering},
};

// As with the inline screen, a panic hook on another worker may have
// to restore the active application screen.
static PUSHED: AtomicBool = AtomicBool::new(false);

pub(in crate::tui) struct Keyboard(bool);

pub(super) fn compatible(term: Option<&str>, program: Option<&str>, multiplexer: bool) -> bool {
    !multiplexer
        && (term == Some("xterm-kitty")
            || (term == Some("xterm-256color") && program == Some("kitty")))
}

impl Keyboard {
    pub(in crate::tui) fn detect() -> Self {
        // Crossterm uses native console key events on Windows.
        Self(
            cfg!(unix)
                && io::stdin().is_terminal()
                && io::stdout().is_terminal()
                && compatible(
                    std::env::var("TERM").ok().as_deref(),
                    std::env::var("TERM_PROGRAM").ok().as_deref(),
                    std::env::var_os("TMUX").is_some() || std::env::var_os("STY").is_some(),
                ),
        )
    }
    pub(in crate::tui) fn sync(&self, writer: &mut impl Write, mono: bool) -> io::Result<()> {
        update(writer, self.0 && !mono, &PUSHED)
    }
}

pub(super) fn restore(writer: &mut impl Write) -> io::Result<()> {
    update(writer, false, &PUSHED)
}

fn update(writer: &mut impl Write, enable: bool, active: &AtomicBool) -> io::Result<()> {
    if active.swap(enable, Ordering::AcqRel) == enable {
        return Ok(());
    }
    if enable {
        execute!(
            writer,
            PushKeyboardEnhancementFlags(
                Flags::DISAMBIGUATE_ESCAPE_CODES | Flags::REPORT_ALTERNATE_KEYS
            )
        )
    } else {
        execute!(writer, PopKeyboardEnhancementFlags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enhanced_keyboard_requires_direct_terminal_identity() {
        assert!(compatible(Some("xterm-kitty"), None, false));
        assert!(compatible(Some("xterm-256color"), Some("kitty"), false));
        assert!(!compatible(Some("xterm-kitty"), Some("kitty"), true));
        assert!(!compatible(Some("xterm-256color"), None, false));
        for term in [
            None,
            Some("dumb"),
            Some("screen-256color"),
            Some("tmux-256color"),
            Some("xterm-kitty-test"),
        ] {
            assert!(!compatible(term, Some("kitty"), false));
        }
    }
    #[cfg(unix)]
    #[test]
    fn enhanced_keyboard_sync_is_balanced_per_screen_and_repaint() {
        let active = AtomicBool::new(false);
        let mut output = Vec::new();
        for enable in [false, true, true, false, false, true, true, false, false] {
            update(&mut output, enable, &active).unwrap();
        }
        assert_eq!(output, b"\x1b[>5u\x1b[<1u\x1b[>5u\x1b[<1u");
    }
}
