//! A style override belongs to the private screen. Never query the user's
//! cursor position or preferences, including on terminals that cannot reply.
use super::super::display::{CursorShape, TranscriptDisplay};
use crossterm::{cursor::SetCursorStyle, execute};
use std::{
    io::{self, Write},
    sync::atomic::{AtomicU8, Ordering},
};

const DEFAULT: SetCursorStyle = SetCursorStyle::DefaultUserShape;

// The panic hook may run on a different worker. The discriminant is only
// compared inside this process, never persisted or sent to the terminal.
static APPLIED: AtomicU8 = AtomicU8::new(DEFAULT as u8);

fn style(shape: CursorShape, blink: bool) -> SetCursorStyle {
    use SetCursorStyle::*;
    match (shape, blink) {
        (CursorShape::Default, _) => DEFAULT,
        (CursorShape::Block, false) => SteadyBlock,
        (CursorShape::Block, true) => BlinkingBlock,
        (CursorShape::Bar, false) => SteadyBar,
        (CursorShape::Bar, true) => BlinkingBar,
        (CursorShape::Underline, false) => SteadyUnderScore,
        (CursorShape::Underline, true) => BlinkingUnderScore,
    }
}

fn apply(
    active: &AtomicU8,
    next: SetCursorStyle,
    send: impl FnOnce(SetCursorStyle) -> io::Result<()>,
) -> io::Result<()> {
    if active.load(Ordering::Acquire) == next as u8 {
        return Ok(());
    }
    // Arm cleanup before a write can partially succeed. Keep it armed
    // through a failed reset so the outer guard can still retry.
    if next != DEFAULT {
        active.store(next as u8, Ordering::Release);
    }
    send(next)?;
    if next == DEFAULT {
        active.store(DEFAULT as u8, Ordering::Release);
    }
    Ok(())
}

pub(in crate::tui) fn enabled() -> bool {
    std::env::var_os("TERM").is_none_or(|term| term != "dumb")
}

pub(in crate::tui) fn update(writer: &mut impl Write, view: TranscriptDisplay) -> io::Result<()> {
    apply(
        &APPLIED,
        style(view.cursor_shape, view.cursor_blink),
        |command| execute!(writer, command),
    )
}

pub(in crate::tui) fn restore(writer: &mut impl Write) -> io::Result<()> {
    apply(&APPLIED, DEFAULT, |command| execute!(writer, command))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::Command;

    #[test]
    fn default_is_silent_and_every_override_is_set_once_per_private_screen() {
        let active = AtomicU8::new(DEFAULT as u8);
        let mut output = String::new();
        let mut set = |shape, blink| {
            apply(&active, style(shape, blink), |command| {
                command.write_ansi(&mut output).unwrap();
                Ok(())
            })
            .unwrap();
        };
        set(CursorShape::Default, false);
        set(CursorShape::Default, true);
        for (shape, blink) in [
            (CursorShape::Block, true),
            (CursorShape::Block, false),
            (CursorShape::Underline, true),
            (CursorShape::Underline, false),
            (CursorShape::Bar, true),
            (CursorShape::Bar, false),
        ] {
            set(shape, blink);
            set(shape, blink);
        }
        set(CursorShape::Default, true);
        set(CursorShape::Default, false);
        set(CursorShape::Bar, false);
        set(CursorShape::Default, false);
        assert_eq!(
            output,
            "\x1b[1 q\x1b[2 q\x1b[3 q\x1b[4 q\x1b[5 q\x1b[6 q\x1b[0 q\x1b[6 q\x1b[0 q"
        );
    }

    #[test]
    fn partial_writes_and_panics_leave_cleanup_armed_until_reset_succeeds() {
        let active = AtomicU8::new(DEFAULT as u8);
        for command in [SetCursorStyle::SteadyBar, DEFAULT] {
            let result = apply(&active, command, |_| Err(io::Error::other("partial flush")));
            assert!(result.is_err());
        }
        assert!(std::panic::catch_unwind(|| {
            let _ = apply(&active, SetCursorStyle::BlinkingBlock, |_| {
                panic!("draw interrupted")
            });
        })
        .is_err());
        let mut resets = 0;
        for _ in 0..2 {
            apply(&active, DEFAULT, |command| {
                assert_eq!(command, DEFAULT);
                resets += 1;
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(resets, 1);
    }
}
