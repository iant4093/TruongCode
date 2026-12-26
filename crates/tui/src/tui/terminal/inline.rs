//! Mini's normal-screen mode shares the outer terminal guard, raw input,
//! cursor, paste and title lifecycle. Never ask the terminal for its cursor
//! position: a PTY might not reply, or the input stream could consume it.
use super::{EnterAlternateScreen, Hide, LeaveAlternateScreen, TuiTerminal};
use crossterm::{execute, style::ResetColor};
use std::{
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
};

// The panic hook can run on a different worker from the terminal host.
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub(in crate::tui) fn supported() -> bool {
    if std::env::var_os("TERM").is_some_and(|term| term == "dumb") {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_OUTPUT_HANDLE,
        };
        let mut flags = 0;
        // SAFETY: read-only console query using a process-owned handle and
        // a valid mode output. Unsupported or redirected consoles fail closed.
        let found = unsafe { GetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), &mut flags) };
        found != 0 && flags & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0
    }
    #[cfg(not(windows))]
    {
        true
    }
}

pub(super) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub(in crate::tui) fn begin(terminal: &mut TuiTerminal) -> io::Result<()> {
    super::keyboard::restore(terminal.backend_mut())?;
    super::cursor::restore(terminal.backend_mut())?;
    execute!(terminal.backend_mut(), ResetColor, LeaveAlternateScreen)?;
    ACTIVE.store(true, Ordering::Release);
    execute!(terminal.backend_mut(), Hide)
}

/// Native draws park the cursor at the first footer row. Erase from there,
/// leaving prior shell lines and committed answers in scrollback.
pub(in crate::tui) const ERASE: &str = "\x1b[0m\r\x1b[J";

pub(super) fn finish(writer: &mut impl Write) -> io::Result<()> {
    ACTIVE.store(false, Ordering::Release);
    writer.write_all(ERASE.as_bytes())?;
    writer.flush()
}

pub(in crate::tui) fn fullscreen(terminal: &mut TuiTerminal) -> io::Result<()> {
    if !active() {
        return Ok(());
    }
    let writer = terminal.backend_mut();
    super::keyboard::restore(writer)?;
    writer.write_all(ERASE.as_bytes())?;
    execute!(writer, EnterAlternateScreen)?;
    ACTIVE.store(false, Ordering::Release);
    execute!(terminal.backend_mut(), Hide)?;
    // Invalidate the alternate buffer and its dimensions, not the shell.
    terminal.resize(terminal.size()?.into())
}
