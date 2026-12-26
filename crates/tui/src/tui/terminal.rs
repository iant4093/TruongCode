//! Terminal lifecycle: raw mode, alternate screen, mouse capture, panic hook
//! and an idempotent RAII guard that restores everything on exit.
//!
//! Every terminal escape sequence the TUI uses for setup is undone by
//! [`restore_terminal`]:
//!
//! * `enable_raw_mode` -> `disable_raw_mode`
//! * `EnterAlternateScreen` -> `LeaveAlternateScreen`
//! * `EnableMouseCapture` -> `DisableMouseCapture`
//! * EnableBracketedPaste -> DisableBracketedPaste
//! * Optional EnableFocusChange -> DisableFocusChange
//! * Optional cursor shape -> terminal default
//! * `Hide` -> `Show`
//!
//! [`install_panic_hook`] chains a hook that calls [`restore_terminal`] *before*
//! the previously installed/default hook, so a panic prints its message on the
//! restored primary screen. [`TerminalGuard`] runs the same restore function
//! from `Drop`, covering normal exits, errors and early returns.
//!
//! The guard's restore action is injectable ([`TerminalGuard::new`]) so tests
//! can verify the "exactly once, including on Drop" contract without touching a
//! real terminal or panicking the test harness.

pub(super) mod attention;
pub(super) mod cursor;
pub(super) mod inline;
pub(super) mod title;

use std::io::{self, Stdout, Write};

use crossterm::cursor::{Hide, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

/// Concrete terminal type used by the interactive app.
pub type TuiTerminal = Terminal<CrosstermBackend<Stdout>>;

/// RAII terminal guard. Runs the provided restore action exactly once: either
/// from an explicit [`TerminalGuard::restore`] call or from `Drop`.
pub struct TerminalGuard {
    restored: bool,
    restore: Box<dyn FnMut() + Send>,
}

impl TerminalGuard {
    /// Create a guard that runs `restore` on drop (or on an explicit
    /// [`TerminalGuard::restore`]). Used directly by tests with a counting
    /// closure; production code uses [`enter_terminal`].
    pub fn new(restore: impl FnMut() + Send + 'static) -> Self {
        Self {
            restored: false,
            restore: Box::new(restore),
        }
    }

    /// Run the restore action if it has not run yet. Idempotent.
    pub fn restore(&mut self) {
        if !self.restored {
            self.restored = true;
            (self.restore)();
        }
    }

    /// Whether the restore action has run.
    pub fn is_restored(&self) -> bool {
        self.restored
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Restore the terminal to its original state. Safe to call multiple times and
/// from a panic hook; individual errors are ignored because there is no safe
/// way to report them during unwinding.
pub fn restore_terminal() {
    let _ = leave_screen();
}

fn leave_screen() -> io::Result<()> {
    attention::restore();
    title::restore();
    let mut stdout = io::stdout();
    // On native Windows consoles Crossterm restores the mode captured when
    // mouse reporting was enabled. That mode was raw. Always restore cooked
    // input last, even if one of the display operations failed.
    let cursor = cursor::restore(&mut stdout);
    let mouse = set_mouse_capture(&mut stdout, false);
    let screen = if inline::active() {
        // No alternate screen to leave. Remove only our temporary footer,
        // including on a panic or an interrupted draw.
        let cleared = inline::finish(&mut stdout);
        let restored = execute!(stdout, DisableBracketedPaste, Show);
        cleared.and(restored)
    } else {
        execute!(stdout, DisableBracketedPaste, LeaveAlternateScreen, Show)
    };
    let cooked = disable_raw_mode();
    cursor.and(mouse).and(screen).and(cooked)
}

pub(super) fn set_mouse_capture(writer: &mut impl Write, enabled: bool) -> io::Result<()> {
    if enabled {
        execute!(writer, EnableMouseCapture)
    } else {
        execute!(writer, DisableMouseCapture)
    }
}

/// Install a panic hook that restores the terminal before delegating to the
/// previously installed (by default the standard) hook.
///
/// Call once at the start of [`crate::tui::run_tui`], before raw mode is
/// enabled. Repeated calls chain onto the previous hook.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous(info);
    }));
}

/// Enter raw mode + alternate screen + mouse capture, hide the cursor, and
/// build the Ratatui terminal with the Crossterm backend.
///
/// The returned [`TerminalGuard`] must be kept alive for the whole session;
/// dropping it (or calling [`TerminalGuard::restore`]) restores the terminal.
/// If any setup step fails the guard created so far is dropped and the terminal
/// is restored before the error is returned.
pub fn enter_terminal() -> io::Result<(TerminalGuard, TuiTerminal)> {
    let guard = TerminalGuard::new(restore_terminal);
    enter_screen()?;
    let backend = CrosstermBackend::new(io::stdout());
    let terminal = Terminal::new(backend)?;
    Ok((guard, terminal))
}

fn enter_screen() -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        Hide
    )?;
    stdout.flush()
}

/// Lend the cooked primary screen to a blocking operation. The caller drops
/// its input stream first, and retains the outer guard even on errors. Reset
/// Ratatui's previous buffer on return so the entire screen is repainted.
pub(super) fn handoff<T>(terminal: &mut TuiTerminal, action: impl FnOnce() -> T) -> io::Result<T> {
    // Ctrl+C in the foreground editor goes to the whole foreground process
    // group. Let the editor handle it instead of taking our session down too.
    #[cfg(unix)]
    let _interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    #[cfg(windows)]
    let _interrupt = crate::runtime::interrupt::watch_ctrl_c()?;

    leave_screen()?;
    // Restore the original cooked settings even when an editor crashes
    // after switching off echo. They become Crossterm's next restore point.
    #[cfg(unix)]
    let cooked = {
        let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr writes to a properly aligned termios and the
        // value is read only on success.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, attrs.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe { attrs.assume_init() }
    };
    let result = action();
    #[cfg(unix)]
    // SAFETY: cooked was obtained from this terminal above.
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &cooked) } != 0 {
        return Err(io::Error::last_os_error());
    }
    enter_screen()?;
    // Fullscreen resize invalidates the entire buffer without querying
    // cursor position. PTYs and some SSH clients never answer that query.
    terminal.resize(terminal.size()?.into())?;
    Ok(result)
}

/// Only stop this process. Never signal a whole process group, which can
/// include an editor, scripts or even the shell that launched us.
#[cfg(unix)]
pub(super) fn suspend() -> Result<(), &'static str> {
    const UNAVAILABLE: &str = "Suspend requires an interactive shell with job control.";
    // SAFETY: these calls read process and terminal identifiers. No pointers
    // are passed. The descriptor belongs to the interactive terminal.
    let group = unsafe { libc::getpgrp() };
    let foreground = || unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) };
    let parent = unsafe { libc::getppid() };
    if foreground() != group
        || parent <= 1
        || unsafe { libc::getpgid(parent) } == group
        || unsafe { libc::getsid(parent) != libc::getsid(0) }
    {
        return Err(UNAVAILABLE);
    }
    // SAFETY: raise targets only this process. If the user runs bg rather
    // than fg, stop again before touching terminal state or reading input.
    if unsafe { libc::raise(libc::SIGTSTP) } != 0 {
        return Err(UNAVAILABLE);
    }
    loop {
        let active = foreground();
        if active == group {
            return Ok(());
        }
        if active < 0 || unsafe { libc::raise(libc::SIGSTOP) } != 0 {
            return Err(UNAVAILABLE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[cfg(unix)]
    #[test]
    fn mouse_capture_switches_terminal_reporting_without_altering_the_screen() {
        use crossterm::Command;
        let mut bytes = Vec::new();
        set_mouse_capture(&mut bytes, true).unwrap();
        set_mouse_capture(&mut bytes, false).unwrap();
        let mut expected = String::new();
        EnableMouseCapture.write_ansi(&mut expected).unwrap();
        DisableMouseCapture.write_ansi(&mut expected).unwrap();
        assert_eq!(bytes, expected.as_bytes());
    }

    #[test]
    fn guard_runs_restore_exactly_once_on_drop() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        {
            let guard = TerminalGuard::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            });
            assert!(!guard.is_restored());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn explicit_restore_is_idempotent_and_drop_does_not_repeat_it() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut guard = TerminalGuard::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        guard.restore();
        assert!(guard.is_restored());
        guard.restore();
        drop(guard);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
