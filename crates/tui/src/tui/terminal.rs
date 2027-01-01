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
//! * Optional program activity -> clear root and all its reports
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
pub(crate) mod emoji;
pub(crate) mod graphics;
pub(super) mod inline;
pub(super) mod input;
pub(super) mod keyboard;
pub(super) mod program_status;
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

/// Observe terminal closure only while a chat or raw prompt owns the tty.
/// The event loop owns cancellation and normal terminal restoration.
pub(super) struct ExitSignals {
    #[cfg(unix)]
    original: [Option<libc::sigaction>; 2],
}

#[cfg(not(unix))]
impl ExitSignals {
    pub(super) fn listen() -> io::Result<Self> {
        Ok(Self {})
    }

    pub(super) fn received(&self) -> Option<i32> {
        None
    }

    pub(super) async fn wait(&self) {
        std::future::pending().await
    }
}

#[cfg(unix)]
mod exit_signals {
    use super::{io, ExitSignals};
    use std::sync::atomic::{AtomicI32, Ordering};

    const SIGNALS: [libc::c_int; 2] = [libc::SIGHUP, libc::SIGTERM];
    const INACTIVE: i32 = -1;
    static REQUEST: AtomicI32 = AtomicI32::new(INACTIVE);

    // A signal can interrupt a thread holding any application or terminal
    // lock. Only record the first request, using a lock-free atomic.
    extern "C" fn request(signal: libc::c_int) {
        let _ = REQUEST.compare_exchange(0, signal, Ordering::Relaxed, Ordering::Relaxed);
    }

    fn disposition(
        signal: libc::c_int,
        new: Option<&libc::sigaction>,
    ) -> io::Result<libc::sigaction> {
        let mut previous = std::mem::MaybeUninit::uninit();
        let action = new.map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: the handler has static lifetime, a null action queries
        // without changing it, and previous is initialized on success.
        if unsafe { libc::sigaction(signal, action, previous.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: sigaction returned success above.
        Ok(unsafe { previous.assume_init() })
    }

    fn restore(signal: libc::c_int, previous: &libc::sigaction) {
        // A library that replaced our handler now owns the signal.
        if disposition(signal, None)
            .is_ok_and(|current| current.sa_sigaction == request as *const () as libc::sighandler_t)
        {
            let _ = disposition(signal, Some(previous));
        }
    }

    impl ExitSignals {
        pub(in crate::tui) fn listen() -> io::Result<Self> {
            // Dispositions are process-wide. A second listener must never
            // reset an active terminal's request or uninstall its handlers.
            REQUEST
                .compare_exchange(INACTIVE, 0, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| io::Error::other("Terminal signal listener already active"))?;
            let mut guard = Self {
                original: [None, None],
            };
            // SAFETY: zero initializes the platform-specific padding and
            // optional fields. Set the handler, flags and signal set before use.
            let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
            action.sa_sigaction = request as *const () as libc::sighandler_t;
            action.sa_flags = libc::SA_RESTART;
            // SAFETY: this is a valid writable sigset_t. No thread mask
            // changes. Exec restores caught handlers to their defaults.
            if unsafe { libc::sigemptyset(&mut action.sa_mask) } != 0 {
                return Err(io::Error::last_os_error());
            }
            for (slot, signal) in guard.original.iter_mut().zip(SIGNALS) {
                if disposition(signal, None)?.sa_sigaction != libc::SIG_DFL {
                    continue;
                }
                let prior = disposition(signal, Some(&action))?;
                if prior.sa_sigaction == libc::SIG_DFL {
                    *slot = Some(prior);
                } else {
                    // Another owner registered between the check and swap.
                    restore(signal, &prior);
                }
            }
            Ok(guard)
        }

        pub(in crate::tui) fn received(&self) -> Option<i32> {
            let signal = REQUEST.load(Ordering::Relaxed);
            (signal > 0).then_some(signal)
        }

        pub(in crate::tui) async fn wait(&self) {
            if self.original.iter().all(Option::is_none) {
                return std::future::pending().await;
            }
            // Wake an idle terminal without a signal thread, a descriptor
            // owned by the handler, or a redraw on each tick.
            while self.received().is_none() {
                tokio::time::sleep(std::time::Duration::from_millis(125)).await;
            }
        }
    }

    impl Drop for ExitSignals {
        fn drop(&mut self) {
            for (slot, signal) in self.original.iter().zip(SIGNALS) {
                if let Some(prior) = slot {
                    restore(signal, prior);
                }
            }
            REQUEST.store(INACTIVE, Ordering::Release);
        }
    }
}

tokio::task_local! {
    static PROMPT_EXIT: std::cell::Cell<Option<i32>>;
    static STARTUP: std::cell::Cell<Option<std::time::Instant>>;
}

/// Give one CLI invocation ownership of raw prompt signals. Merely parsing a
/// command or reading a pipe never installs a signal handler. The binary maps
/// the result to an exit code after the terminal and signal guards have dropped.
pub async fn command_status<E>(
    command: impl std::future::Future<Output = Result<i32, E>>,
) -> Result<i32, E> {
    let command = PROMPT_EXIT.scope(std::cell::Cell::new(None), async {
        let result = command.await;
        prompt_exit().map_or(result, Ok)
    });
    if std::env::var_os("OPENCODE_SHOW_TTFD").is_some_and(|value| value == "1") {
        STARTUP
            .scope(
                std::cell::Cell::new(Some(std::time::Instant::now())),
                command,
            )
            .await
    } else {
        command.await
    }
}

/// Baseline for one CLI invocation, before parsing and loading the workspace.
/// An onboarding or pre-session draft frame never consumes this timestamp.
pub(super) fn take_startup() -> Option<std::time::Instant> {
    STARTUP.try_with(std::cell::Cell::take).ok().flatten()
}

pub(crate) fn prompt_exit() -> Option<i32> {
    PROMPT_EXIT.try_with(std::cell::Cell::get).ok().flatten()
}

impl ExitSignals {
    /// The enclosing command owns the status. Its terminal and input
    /// guards finish unwinding before the binary reports this signal.
    pub(super) fn check_prompt_exit(&self) -> io::Result<()> {
        if let Some(signal) = self.received() {
            let _ = PROMPT_EXIT.try_with(|code| code.set(Some(128 + signal)));
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }
}

/// The same raw input lifetime for private forms and hidden credentials.
/// The screen restoration callback only touches the descriptor it drew on.
pub(crate) struct Prompt {
    signals: Option<ExitSignals>,
    restore: Option<fn() -> io::Result<()>>,
}

impl Prompt {
    pub(crate) fn run<T>(
        restore: fn() -> io::Result<()>,
        operation: impl FnOnce(&Self) -> io::Result<T>,
    ) -> io::Result<T> {
        let signals = PROMPT_EXIT
            .try_with(|_| ExitSignals::listen())
            .ok()
            .transpose()?;
        enable_raw_mode()?;
        let mut prompt = Self {
            signals,
            restore: Some(restore),
        };
        #[cfg(unix)]
        let result = nonblocking_sequences().and_then(|()| operation(&prompt));
        #[cfg(not(unix))]
        let result = operation(&prompt);
        prompt.finish()?;
        // Check after restoration too. A signal arriving during a redraw or
        // while a key is ready must not turn that key into a confirmation.
        if let Some(signals) = &prompt.signals {
            signals.check_prompt_exit()?;
        }
        result
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(restore) = self.restore.take() {
            let screen = restore();
            let input = restore_input();
            screen.and(input)?;
        }
        Ok(())
    }

    /// Read within the remaining budget of an interactive CLI prompt.
    /// Stay on the thread owning raw mode, including on timeout and signals.
    pub(crate) fn read_for(
        &self,
        remaining: std::time::Duration,
    ) -> io::Result<crossterm::event::Event> {
        let started = std::time::Instant::now();
        loop {
            if let Some(signals) = &self.signals {
                signals.check_prompt_exit()?;
            }
            let left = remaining.saturating_sub(started.elapsed());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if crossterm::event::poll(left.min(std::time::Duration::from_millis(100)))? {
                return crossterm::event::read();
            }
        }
    }

    pub(crate) fn read(&self) -> io::Result<crossterm::event::Event> {
        #[cfg(unix)]
        if let Some(signals) = &self.signals {
            while signals.received().is_none() {
                if crossterm::event::poll(std::time::Duration::from_millis(100))? {
                    return crossterm::event::read();
                }
            }
            return Err(io::ErrorKind::Interrupted.into());
        }
        crossterm::event::read()
    }
}

impl Drop for Prompt {
    fn drop(&mut self) {
        // The normal path propagates both restoration errors. This fallback
        // only runs the callback if the operation unwound.
        let _ = self.finish();
    }
}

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
    program_status::restore();
    attention::restore();
    title::restore();
    let mut stdout = io::stdout();
    // On native Windows consoles Crossterm restores the mode captured when
    // mouse reporting was enabled. That mode was raw. Always restore cooked
    // input last, even if one of the display operations failed.
    let images = graphics::restore(&mut stdout);
    let keys = keyboard::restore(&mut stdout);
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
    let cooked = restore_input();
    images
        .and(keys)
        .and(cursor)
        .and(mouse)
        .and(screen)
        .and(cooked)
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

/// Reuse the alternate screen across startup steps. Enter only once so
/// terminal restoration always belongs to exactly one guard.
pub(crate) fn ensure_terminal(
    terminal: &mut Option<(TerminalGuard, TuiTerminal)>,
) -> io::Result<&mut (TerminalGuard, TuiTerminal)> {
    match terminal {
        Some(pair) => Ok(pair),
        None => Ok(terminal.insert(enter_terminal()?)),
    }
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

pub(crate) fn restore_input() -> io::Result<()> {
    disable_raw_mode()?;
    #[cfg(target_os = "macos")]
    {
        // Darwin marks input for canonical processing when returning to
        // cooked mode. Ask the line discipline to finish that transition
        // before the shell or an editor inherits it. Never read or flush it.
        let mut available: libc::c_int = 0;
        // SAFETY: FIONREAD writes just one int and leaves stdin open.
        unsafe {
            libc::ioctl(libc::STDIN_FILENO, libc::FIONREAD, &mut available);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn nonblocking_sequences() -> io::Result<()> {
    // The raw-mode parser reads again when a UTF-8 or paste sequence
    // spans multiple writes. Let that read return to poll on an empty
    // tty so even a cut-off paste cannot hold shutdown or handoff open.
    // File status flags are shared with the shell, so leave them alone.
    let mut attrs = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: tcgetattr initializes the attributes on success.
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, attrs.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: tcgetattr succeeded. Crossterm retains the pre-raw state.
    let mut attrs = unsafe { attrs.assume_init() };
    attrs.c_cc[libc::VMIN] = 0;
    attrs.c_cc[libc::VTIME] = 0;
    // SAFETY: apply these attributes to the same terminal.
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &attrs) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn enter_screen() -> io::Result<()> {
    enable_raw_mode()?;
    #[cfg(unix)]
    nonblocking_sequences()?;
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

    #[tokio::test]
    async fn prompt_status_is_scoped_and_never_maps_an_unrelated_interrupt() {
        assert!(PROMPT_EXIT.try_with(|_| ()).is_err());
        let status = command_status(async {
            assert_eq!(prompt_exit(), None);
            PROMPT_EXIT.with(|code| code.set(Some(143)));
            Err(io::ErrorKind::Interrupted)
        })
        .await;
        assert_eq!(status, Ok(143));
        assert_eq!(prompt_exit(), None);
        let unrelated = command_status(async { Err(io::ErrorKind::Interrupted) }).await;
        assert_eq!(unrelated, Err(io::ErrorKind::Interrupted));
        assert!(PROMPT_EXIT.try_with(|_| ()).is_err());
    }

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
