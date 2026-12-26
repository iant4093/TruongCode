//! One user-approved, in-memory PTY. Neither I/O direction passes through
//! the agent, transcript, clipboard, event bus or asynchronous chat jobs.
use super::{
    input,
    screen::{Screen, Size},
};
use crate::{
    runtime::TerminalAccess,
    tui::{palette::unsafe_character, theme::Theme},
};
use crossterm::event::KeyEvent;
use opencode_tools::terminal::{
    ReviewedLaunch, TerminalEventSink, TerminalExitEvent, TerminalManager, TerminalOutputEvent,
};
use ratatui::{layout::Rect, Frame};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex, MutexGuard, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;

const STARTUP: Duration = Duration::from_secs(15);
const RECHECK: Duration = Duration::from_millis(750);
const DRAIN: Duration = Duration::from_secs(3);
const CAPACITY: usize = 128;
const STALE: &str = "The terminal owner, folder, permissions or shell changed.";
const FAILED: &str = "Could not start this terminal. Review the folder and installed shell.";
const WRITE_FAILED: &str = "The terminal stopped accepting input.";
const OVERFLOW: &str = "Terminal closed to prevent incomplete input.";
const TIMEOUT: &str = "Terminal startup timed out. Review the shell again.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Phase {
    Starting,
    Live,
    Exited(Option<u32>),
    Failed(&'static str),
    Closed,
}

impl Phase {
    fn open(self) -> bool {
        matches!(self, Self::Starting | Self::Live)
    }
}

// The reader owns the bytes until they're parsed, and delivers no raw
// output to a channel. Holding at most one bounded grid also places a
// hard bound on memory when a hidden terminal produces continuous output.
struct View {
    phase: Phase,
    screen: Option<Screen>,
    focus: u64,
}

struct Sink {
    id: OnceLock<String>,
    view: Mutex<View>,
    dirty: AtomicBool,
}

impl Sink {
    fn new() -> Self {
        Self {
            id: OnceLock::new(),
            view: Mutex::new(View {
                phase: Phase::Starting,
                screen: None,
                focus: 0,
            }),
            dirty: AtomicBool::new(false),
        }
    }

    fn view(&self) -> MutexGuard<'_, View> {
        match self.view.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut view = poisoned.into_inner();
                view.phase = Phase::Failed(WRITE_FAILED);
                view.screen = None;
                view
            }
        }
    }

    fn phase(&self) -> Phase {
        self.view().phase
    }

    fn mark(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    fn retire(&self, phase: Phase) {
        let mut view = self.view();
        if !matches!(view.phase, Phase::Failed(_) | Phase::Closed) {
            view.phase = phase;
            view.screen = None;
            self.mark();
        }
    }

    fn activate(&self) {
        let mut view = self.view();
        if view.phase == Phase::Starting {
            view.phase = Phase::Live;
            self.mark();
        }
    }
}

impl TerminalEventSink for Sink {
    fn output(&self, _: &TerminalOutputEvent) {}

    fn bytes(&self, id: &str, data: &[u8]) {
        if self.id.get().map(String::as_str) != Some(id) {
            return;
        }
        let mut view = self.view();
        if view.phase.open() {
            if let Some(screen) = view.screen.as_mut() {
                screen.process(data);
                self.mark();
            }
        }
    }

    fn exit(&self, event: &TerminalExitEvent) {
        if self.id.get() != Some(&event.id) {
            return;
        }
        let mut view = self.view();
        if view.phase.open() {
            view.phase = Phase::Exited(event.code);
            self.mark();
        }
    }
}

/// The executable and directory that will be used on explicit consent.
/// No command arguments, initial input, history or reconnect capability.
pub(super) struct Prepared {
    access: TerminalAccess,
    review: ReviewedLaunch,
    manager: Arc<TerminalManager>,
    sink: Arc<Sink>,
}

fn label(text: Option<&str>) -> Result<&str, &'static str> {
    text.filter(|s| !s.is_empty() && !s.chars().any(unsafe_character))
        .ok_or(FAILED)
}

impl Prepared {
    pub(super) fn prepare(
        access: TerminalAccess,
        root: &Path,
        shell: Option<&str>,
    ) -> Result<Self, &'static str> {
        if !access.current() {
            return Err(STALE);
        }
        let sink = Arc::new(Sink::new());
        let manager = Arc::new(TerminalManager::new(sink.clone()));
        let review = manager
            .prepare_reviewed(root, access.cwd(), shell)
            .map_err(|_| FAILED)?;
        label(review.program().to_str())?;
        label(review.cwd().to_str())?;
        label(Some(review.shell()))?;
        Ok(Self {
            access,
            review,
            manager,
            sink,
        })
    }

    pub(super) fn program(&self) -> &str {
        self.review.program().to_str().unwrap_or_default()
    }

    pub(super) fn cwd(&self) -> &str {
        self.review.cwd().to_str().unwrap_or_default()
    }

    pub(super) fn shell(&self) -> &str {
        self.review.shell()
    }

    /// Consume this approval exactly once. Until the child is verified and
    /// attached, the pane accepts no input, including a repeated Enter.
    pub(super) fn start(self, size: Size) -> Result<Session, &'static str> {
        // Reject a review invalidated while the dialog was open before
        // creating a tab. The worker checks again at spawn and attach.
        if !self.current() {
            return Err(STALE);
        }
        let (send, receive) = mpsc::sync_channel(CAPACITY);
        self.sink.view().screen = Some(Screen::new(size));
        let session = Session {
            manager: self.manager.clone(),
            sink: self.sink.clone(),
            shell: self.shell().to_owned(),
            started: Instant::now(),
            send,
            size,
            shutdown: false,
        };
        let started = session.started;
        thread::Builder::new()
            .name("terminal-input".into())
            .spawn(move || {
                self.run(receive, size, started);
            })
            .map_err(|_| FAILED)?;
        Ok(session)
    }

    fn current(&self) -> bool {
        self.access.current() && self.review.current()
    }

    fn starting(&self, started: Instant) -> bool {
        self.sink.phase() == Phase::Starting
            && self.current()
            && started.elapsed() < STARTUP
            && self.sink.phase() == Phase::Starting
    }

    fn launch(&self, size: Size, started: Instant) -> Result<String, &'static str> {
        if !self.starting(started) {
            return Err(STALE);
        }
        let owner = Uuid::new_v4().to_string();
        let info = self
            .manager
            .open_reviewed(
                &self.review,
                size.cols.get(),
                size.rows.get(),
                &owner,
                || self.starting(started),
                || self.access.launched(),
            )
            .map_err(|_| FAILED)?;
        if self.sink.id.set(info.id.clone()).is_err() || !self.starting(started) {
            return Err(STALE);
        }
        self.manager.attach(&info.id, &owner).map_err(|_| FAILED)?;
        self.sink.activate();
        Ok(info.id)
    }

    fn run(self, receive: Receiver<Command>, size: Size, started: Instant) {
        let result = self
            .launch(size, started)
            .and_then(|id| self.process(&id, receive));
        if let Err(message) = result {
            self.sink.retire(Phase::Failed(message));
        }
        self.manager.close_all();
    }

    fn process(&self, id: &str, receive: Receiver<Command>) -> Result<(), &'static str> {
        let mut queued = Queue {
            receive,
            pending: None,
        };
        loop {
            let command = queued.next();
            if matches!(command, Some(Command::Stop))
                || matches!(self.sink.phase(), Phase::Failed(_) | Phase::Closed)
            {
                return Ok(());
            }
            if !self.current() {
                return Err(STALE);
            }
            // Keep checking the owner of a finished screen, too. Switching
            // projects must not make old terminal contents visible.
            let Some(command) = command else {
                continue;
            };
            let result = match command {
                Command::Write(focus, input) | Command::Typed(focus, input) => {
                    let view = self.sink.view();
                    if view.phase != Phase::Live || view.focus != focus {
                        continue;
                    }
                    drop(view);
                    self.manager.write(id, &input)
                }
                Command::Resize(size) => {
                    let mut view = self.sink.view();
                    if view.phase != Phase::Live {
                        continue;
                    }
                    if let Some(screen) = view.screen.as_mut() {
                        screen.resize(size);
                    }
                    self.sink.mark();
                    drop(view);
                    self.manager.resize(id, size.cols.get(), size.rows.get())
                }
                Command::Stop => return Ok(()),
            };
            if result.is_err() && self.sink.phase() == Phase::Live {
                return Err(WRITE_FAILED);
            }
        }
    }
}

enum Command {
    Write(u64, Zeroizing<String>),
    Typed(u64, Zeroizing<String>),
    Resize(Size),
    Stop,
}

// Checking the owner reads the current folder, permissions, agent and
// credential store. Amortize that work for an already queued run of typed
// characters. Never wait for more input, merge across a focus boundary, or
// let an Enter, control sequence, paste or resize share an authorization.
const MAX_KEYS: usize = 64;

struct Queue {
    receive: Receiver<Command>,
    pending: Option<Command>,
}

fn printable_key(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| !c.is_control()) && chars.next().is_none()
}

impl Queue {
    fn next(&mut self) -> Option<Command> {
        let first = match self.pending.take() {
            Some(command) => command,
            None => match self.receive.recv_timeout(RECHECK) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => return None,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Some(Command::Stop),
            },
        };
        if !matches!(&first, Command::Resize(_) | Command::Typed(..)) {
            return Some(first);
        }
        let mut batch = first;
        for index in 1..MAX_KEYS {
            let next = match self.receive.try_recv() {
                Ok(Command::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                    return Some(Command::Stop)
                }
                Ok(next) => next,
                Err(mpsc::TryRecvError::Empty) => break,
            };
            match (&mut batch, next) {
                (Command::Typed(epoch, text), Command::Typed(next_epoch, more))
                    if *epoch == next_epoch =>
                {
                    if index == 1 {
                        // Allocate once before combining sensitive inputs.
                        // Reallocation would free an unwiped partial string.
                        let mut joined = Zeroizing::new(String::with_capacity(MAX_KEYS * 4));
                        joined.push_str(text);
                        *text = joined;
                    }
                    text.push_str(&more);
                }
                (Command::Resize(previous), Command::Resize(size)) => *previous = size,
                (_, later) => {
                    self.pending = Some(later);
                    break;
                }
            }
        }
        Some(batch)
    }
}

pub(super) struct Session {
    manager: Arc<TerminalManager>,
    sink: Arc<Sink>,
    send: SyncSender<Command>,
    started: Instant,
    shell: String,
    size: Size,
    shutdown: bool,
}

impl Session {
    pub(super) fn phase(&self) -> Phase {
        self.sink.phase()
    }

    pub(super) fn shell(&self) -> &str {
        &self.shell
    }

    pub(super) fn changed(&mut self) -> bool {
        if self.started.elapsed() >= STARTUP && self.phase() == Phase::Starting {
            self.fail(TIMEOUT);
        }
        self.sink.dirty.swap(false, Ordering::AcqRel)
    }

    /// A key queued before switching away must never be delivered on a
    /// later focus, even if the user switches straight back.
    pub(super) fn blur(&self) {
        let mut view = self.sink.view();
        view.focus = view.focus.wrapping_add(1);
    }

    fn enqueue(&mut self, command: Command) -> Result<(), &'static str> {
        if self.send.try_send(command).is_err() {
            // In particular never drop one character and send a later Enter.
            self.fail(OVERFLOW);
            return Err(OVERFLOW);
        }
        Ok(())
    }

    fn write(
        &mut self,
        encode: impl FnOnce(&Screen) -> Option<String>,
        typed: bool,
        error: &'static str,
    ) -> Result<(), &'static str> {
        let mut view = self.sink.view();
        if view.phase != Phase::Live {
            return Err(WRITE_FAILED);
        }
        let focus = view.focus;
        let screen = view.screen.as_mut().ok_or(WRITE_FAILED)?;
        let input = Zeroizing::new(encode(screen).ok_or(error)?);
        if screen.offset() > 0 {
            screen.follow();
            self.sink.mark();
        }
        drop(view);
        if typed && printable_key(&input) {
            self.enqueue(Command::Typed(focus, input))
        } else {
            self.enqueue(Command::Write(focus, input))
        }
    }

    pub(super) fn key(&mut self, key: KeyEvent) -> Result<(), &'static str> {
        self.write(
            |s| input::encode(key, s.application_cursor(), cfg!(windows)),
            true,
            "Unsupported terminal key.",
        )
    }

    pub(super) fn paste(&mut self, text: &str) -> Result<(), &'static str> {
        self.write(
            |s| input::paste(text, s.bracketed_paste()),
            false,
            "Paste a single line of plain text up to 8 KiB.",
        )
    }

    pub(super) fn resize(&mut self, size: Size) {
        if self.size != size && self.phase().open() {
            self.size = size;
            let _ = self.enqueue(Command::Resize(size));
        }
    }

    pub(super) fn scroll(&self, delta: isize) {
        if let Some(screen) = &mut self.sink.view().screen {
            screen.scroll(delta);
            self.sink.mark();
        }
    }

    pub(super) fn offset(&self) -> usize {
        self.sink.view().screen.as_ref().map_or(0, Screen::offset)
    }

    pub(super) fn paint(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        focused: bool,
        monochrome: bool,
    ) {
        let view = self.sink.view();
        if let Some(screen) = &view.screen {
            screen.paint(
                frame,
                area,
                theme,
                focused && view.phase == Phase::Live,
                monochrome,
            );
        }
    }

    fn fail(&mut self, message: &'static str) {
        self.sink.retire(Phase::Failed(message));
        self.close();
    }

    /// Cancellation must be independent of the writer. It could be blocked
    /// by a child that has stopped reading its stdin.
    pub(super) fn close(&mut self) -> Option<JoinHandle<bool>> {
        if self.shutdown {
            return None;
        }
        self.shutdown = true;
        self.sink.retire(Phase::Closed);
        let _ = self.send.try_send(Command::Stop);
        if tokio::runtime::Handle::try_current().is_ok() {
            Some(self.manager.begin_shutdown(DRAIN))
        } else {
            let manager = self.manager.clone();
            let _ = thread::Builder::new()
                .name("terminal-stop".into())
                .spawn(move || {
                    manager.close_all();
                    manager.wait_until_idle(DRAIN);
                });
            None
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}
