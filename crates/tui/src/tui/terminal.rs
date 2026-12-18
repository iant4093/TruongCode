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
    let _ = disable_raw_mode();
    let mut stdout = io::stdout();
    let _ = execute!(
        stdout,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
    let _ = stdout.flush();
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
    enable_raw_mode()?;
    let guard = TerminalGuard::new(restore_terminal);
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        Hide
    )?;
    stdout.flush()?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok((guard, terminal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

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
