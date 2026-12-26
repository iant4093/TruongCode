//! T28 — real interactive terminal sessions backed by a PTY.
//!
//! The desktop terminal is a genuine shell, not a fake command runner: each
//! tab owns its own PTY pair (via `portable-pty`), spawns the user's login
//! shell (`$SHELL`, falling back to `zsh`/`bash`/`sh`; `pwsh`/`powershell`/
//! `cmd` on Windows) in the active workspace, and streams raw bytes to the
//! frontend where xterm.js renders them. Input, window-size changes and
//! process lifecycle all cross the PTY.
//!
//! T96 adds a curated shell choice: `terminal_open` accepts an optional
//! `shell` id (`default`, `zsh`, `bash`, `sh`; `pwsh`/`powershell`/`cmd` on
//! Windows) and `list_terminal_shells` reports which curated names resolve on
//! `PATH`. Arbitrary command strings or paths are never accepted — anything
//! outside the allowlist is rejected with `invalid shell` before a PTY or
//! process exists, and named shells keep the same `-l` login/interactive
//! semantics as the default shell.
//!
//! # Wire contract
//!
//! Commands (all async, so the webview never blocks on a slow PTY write):
//!
//! * `terminal_open(cwd?, cols, rows, shell?, expectedWorkspace, deferOutput?) -> TerminalInfo`
//! * `terminal_attach(id, expectedWorkspace, cwd?)` releases a deferred reader.
//! * `terminal_write(id, data)`
//! * `terminal_resize(id, cols, rows)`
//! * `terminal_list() -> TerminalInfo[]`
//! * `terminal_close(id) -> bool`
//! * `terminal_close_all() -> usize`
//! * `list_terminal_shells() -> TerminalShellInfo[]`
//!
//! Events (emitted from owned OS threads, never the UI thread):
//!
//! * `tc://terminal-output` `{ id, data_base64 }` — raw PTY bytes, base64 so
//!   the webview receives the exact byte stream (xterm writes a `Uint8Array`).
//! * `tc://terminal-exit` `{ id, code, signal }` — `code` is `null` when the
//!   shell was terminated by a signal (`signal` carries the name then).
//!
//! # Lifecycle and safety
//!
//! * Output is read on a dedicated OS thread in ≤8 KiB chunks and forwarded
//!   immediately; the backend never accumulates scrollback (xterm owns it).
//! * Closing a session (or the app exiting) sends `SIGHUP` to the shell's
//!   process group and the terminal's foreground group, then the reader thread
//!   escalates to `SIGKILL` if the process has not exited after a short grace
//!   period. On Windows the child is terminated and the ConPTY master dropped
//!   so the blocked reader observes EOF. No orphan shells are left behind.
//! * The host resolves `cwd` from the displayed session's saved directory.
//!   A draft opens at the workspace root. Never accept a browser path.
//! * Provider `*_API_KEY` environment variables are scrubbed from the shell
//!   environment. We advertise the embedded terminal's capabilities and
//!   remove the launching emulator's shell hooks and session identity.
//!   Git askpass, SSH and the user's other settings remain available.
//! * At most [`DEFAULT_MAX_SESSIONS`] (8) live sessions; sizes are clamped to
//!   the PTY's supported range. Every fallible step returns a clean error
//!   string — panicking unwraps/expects appear only in tests.

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{
    native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;

use crate::app::AppRuntime;

#[cfg(unix)]
mod descendants;
mod links;
pub use links::TerminalFileLink;

/// Tauri event carrying raw PTY output bytes (base64-encoded).
pub const TERMINAL_OUTPUT_EVENT: &str = "tc://terminal-output";
/// Tauri event carrying the exit status of a terminal's shell process.
pub const TERMINAL_EXIT_EVENT: &str = "tc://terminal-exit";

/// Maximum number of concurrently open terminals per app instance.
pub const DEFAULT_MAX_SESSIONS: usize = 8;
/// Smallest accepted terminal width (columns).
pub const MIN_COLS: u16 = 2;
/// Largest accepted terminal width (columns).
pub const MAX_COLS: u16 = 500;
/// Smallest accepted terminal height (rows).
pub const MIN_ROWS: u16 = 1;
/// Largest accepted terminal height (rows).
pub const MAX_ROWS: u16 = 300;
/// Bytes requested per PTY read; also the largest single output event.
pub const READ_CHUNK_BYTES: usize = 8192;
/// Largest single `terminal_write` payload accepted over IPC.
pub const MAX_WRITE_BYTES: usize = 1024 * 1024;
/// How long the reader polls for a stop request before checking again (Unix).
#[cfg(unix)]
const READER_POLL_MS: libc::c_int = 50;
/// Grace period for a shell to exit on its own after EOF (no stop requested).
#[cfg(unix)]
const NATURAL_EXIT_GRACE: Duration = Duration::from_millis(2000);
/// Grace period for a shell to exit after `SIGHUP` before `SIGKILL` is sent.
#[cfg(unix)]
const HANGUP_GRACE: Duration = Duration::from_millis(500);
/// How long to keep waiting for the child after a forced `SIGKILL`.
const KILL_REAP_GRACE: Duration = Duration::from_millis(1500);

/// One live terminal's public identity (serialized to the frontend).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    /// Stable opaque terminal id (UUID v4).
    pub id: String,
    /// Human tab label (`Terminal 1`, `Terminal 2`, …).
    pub title: String,
    /// Canonical working directory the shell was started in.
    pub cwd: String,
    /// Shell display name (`zsh`, `bash`, `pwsh`, …).
    pub shell: String,
}

/// Shell id that resolves the default login shell (`$SHELL` on Unix,
/// `pwsh → powershell → cmd` on Windows).
pub const DEFAULT_SHELL_ID: &str = "default";
/// Curated shell ids accepted by `terminal_open` in addition to `default`.
#[cfg(unix)]
pub const CURATED_SHELL_IDS: &[&str] = &["zsh", "bash", "sh"];
/// Curated shell ids accepted by `terminal_open` in addition to `default`.
#[cfg(windows)]
pub const CURATED_SHELL_IDS: &[&str] = &["pwsh", "powershell", "cmd"];
/// Every shell id accepted by `terminal_open` (`default` + curated names).
#[cfg(unix)]
pub const ALLOWED_SHELL_IDS: &[&str] = &["default", "zsh", "bash", "sh"];
/// Every shell id accepted by `terminal_open` (`default` + curated names).
#[cfg(windows)]
pub const ALLOWED_SHELL_IDS: &[&str] = &["default", "pwsh", "powershell", "cmd"];

/// Longest path/label fragment echoed in shell discovery payloads.
const SHELL_DISPLAY_MAX_CHARS: usize = 200;

/// One selectable terminal shell reported by `list_terminal_shells`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalShellInfo {
    /// Stable id passed to `terminal_open` (`default`, `zsh`, `bash`, `sh`, …).
    pub id: String,
    /// Display-safe label (`Default ($SHELL: /bin/zsh)`, `zsh`, …).
    pub label: String,
    /// True when the shell resolves to an executable that can be spawned.
    pub available: bool,
    /// Resolved executable path (display-safe), when one was found.
    pub path: Option<String>,
}

/// Process environment snapshot used to resolve terminal shells.
///
/// Captured once per call so discovery and spawning agree; injectable in tests
/// without mutating the process environment (no `set_var` races).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellEnvironment {
    /// `$SHELL` — Unix login shell preference.
    pub shell: Option<OsString>,
    /// `$PATH` searched for the curated shell names.
    pub path: Option<OsString>,
    /// `$COMSPEC` — last-resort Windows command interpreter.
    #[cfg(windows)]
    pub comspec: Option<OsString>,
}

impl ShellEnvironment {
    /// Snapshot the live process environment.
    pub fn from_process() -> Self {
        Self {
            shell: std::env::var_os("SHELL"),
            path: std::env::var_os("PATH"),
            #[cfg(windows)]
            comspec: std::env::var_os("COMSPEC"),
        }
    }

    /// Explicit `$SHELL` / `$PATH` for tests and embedders.
    pub fn new(shell: Option<&str>, path: Option<&str>) -> Self {
        Self {
            shell: shell.map(OsString::from),
            path: path.map(OsString::from),
            #[cfg(windows)]
            comspec: None,
        }
    }
}

/// Payload of the `tc://terminal-output` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutputEvent {
    pub id: String,
    /// Base64 of the raw PTY bytes (standard alphabet, `=` padded).
    pub data_base64: String,
}

/// Payload of the `tc://terminal-exit` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExitEvent {
    pub id: String,
    /// Exit code for a normal exit; `None` when terminated by a signal.
    pub code: Option<u32>,
    /// Signal name when the process was terminated by a signal.
    pub signal: Option<String>,
}

/// Tunable limits for a [`TerminalManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalLimits {
    pub max_sessions: usize,
    pub min_cols: u16,
    pub max_cols: u16,
    pub min_rows: u16,
    pub max_rows: u16,
}

impl Default for TerminalLimits {
    fn default() -> Self {
        Self {
            max_sessions: DEFAULT_MAX_SESSIONS,
            min_cols: MIN_COLS,
            max_cols: MAX_COLS,
            min_rows: MIN_ROWS,
            max_rows: MAX_ROWS,
        }
    }
}

/// Explicit shell program + arguments.
///
/// The desktop commands leave this `None` and resolve `$SHELL`; tests and
/// embedders can pin a deterministic shell (for example `/bin/sh` with no
/// arguments).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub name: String,
}

impl ShellLaunch {
    pub fn new(program: impl Into<PathBuf>, args: &[&str], name: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            name: name.into(),
        }
    }
}

/// Options for [`TerminalManager::new_with_options`].
#[derive(Debug, Clone, Default)]
pub struct TerminalOptions {
    pub limits: TerminalLimits,
    /// Override the `$SHELL` resolution (tests / embedders).
    pub shell: Option<ShellLaunch>,
}

/// Destination for terminal output/exit events.
///
/// Production wires [`TauriTerminalSink`]; tests use a recording sink so the
/// whole PTY → reader → event path is exercised without a Tauri runtime.
pub trait TerminalEventSink: Send + Sync {
    fn output(&self, event: &TerminalOutputEvent);
    fn exit(&self, event: &TerminalExitEvent);
}

/// Emits terminal events through the Tauri app handle (`tc://terminal-*`).
pub struct TauriTerminalSink<R: tauri::Runtime = tauri::Wry> {
    app: AppHandle<R>,
}

impl<R: tauri::Runtime> TauriTerminalSink<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> TerminalEventSink for TauriTerminalSink<R> {
    fn output(&self, event: &TerminalOutputEvent) {
        let _ = self.app.emit_filter(
            TERMINAL_OUTPUT_EVENT,
            event,
            crate::settings_window::workbench_target,
        );
    }

    fn exit(&self, event: &TerminalExitEvent) {
        let _ = self.app.emit_filter(
            TERMINAL_EXIT_EVENT,
            event,
            crate::settings_window::workbench_target,
        );
    }
}

/// Shared state between the manager and its detached reader threads.
struct Shared {
    sink: Arc<dyn TerminalEventSink>,
    state: Mutex<ManagerState>,
    /// Number of reader threads still running (for `wait_until_idle`).
    active_readers: Mutex<usize>,
    idle: Condvar,
}

struct ManagerState {
    sessions: Vec<Session>,
    next_title: u64,
}

struct Session {
    info: TerminalInfo,
    link_scope: Option<links::LinkScope>,
    // Drop the one-shot sender before releasing the PTY. ConPTY shutdown can
    // itself wait for its reader to drain. The OS pipe provides backpressure
    // while the workbench installs the exact terminal id in its event router.
    pending: Option<(String, mpsc::Sender<()>)>,
    /// Close the entire console job before releasing the ConPTY master.
    #[cfg(windows)]
    _job: Option<opencode_tools::bash::ProcessTree>,
    /// Kept for `resize`; on Unix the reader thread holds a clone so the raw
    /// descriptor cannot be recycled while a poll is in flight.
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    stop: Arc<AtomicBool>,
    process: ShellProcess,
}

#[derive(Clone)]
struct ShellProcess {
    group: Option<ProcessGroup>,
    #[cfg(unix)]
    state: Arc<Mutex<ExitState>>,
}

#[cfg(unix)]
#[derive(Default)]
struct ExitState {
    // A cloned Unix killer addresses a PID. Serialize it with try_wait so
    // it can never run after the reader has released that PID to the OS.
    finished: bool,
    cleanup: Option<descendants::Cleanup>,
}

impl Shared {
    fn lock_state(&self) -> std::sync::MutexGuard<'_, ManagerState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Transfer terminal handles out of the registry before closing them.
    fn take_session(&self, id: &str) -> Option<Session> {
        let mut state = self.lock_state();
        let index = state
            .sessions
            .iter()
            .position(|session| session.info.id == id)?;
        Some(state.sessions.remove(index))
    }

    fn reader_started(&self) {
        let mut count = match self.active_readers.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *count = count.saturating_add(1);
    }

    fn reader_finished(&self) {
        let mut count = match self.active_readers.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *count = count.saturating_sub(1);
        self.idle.notify_all();
    }
}

#[cfg(unix)]
type ProcessGroup = libc::pid_t;
#[cfg(not(unix))]
type ProcessGroup = u32;

/// Manager for the app's PTY-backed terminal sessions.
///
/// Managed as `Arc<TerminalManager>` in Tauri state; safe to call from any
/// thread. Reader threads are detached and own their shell's `Child` handle.
pub struct TerminalManager {
    retired: AtomicBool,
    shared: Arc<Shared>,
    options: TerminalOptions,
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        // Defensive cleanup: if the manager is dropped without the host calling
        // `close_all` (tests, embedders, unexpected teardown), never leave
        // shells running without a terminal.
        self.close_all();
    }
}

impl TerminalManager {
    /// Create a manager with the default shell resolution and limits.
    pub fn new(sink: Arc<dyn TerminalEventSink>) -> Self {
        Self::new_with_options(sink, TerminalOptions::default())
    }

    /// Create a manager with explicit options (limits, pinned shell).
    pub fn new_with_options(sink: Arc<dyn TerminalEventSink>, options: TerminalOptions) -> Self {
        Self {
            retired: AtomicBool::new(false),
            shared: Arc::new(Shared {
                sink,
                state: Mutex::new(ManagerState {
                    sessions: Vec::new(),
                    next_title: 0,
                }),
                active_readers: Mutex::new(0),
                idle: Condvar::new(),
            }),
            options,
        }
    }

    /// Open a new PTY-backed shell in `cwd` using the default shell.
    ///
    /// Returns the public [`TerminalInfo`] once the shell has been spawned and
    /// its reader thread started. Output/exit events flow through the sink.
    pub fn open(&self, cwd: &Path, cols: u16, rows: u16) -> Result<TerminalInfo, String> {
        self.open_with_shell_in(cwd, cols, rows, None, &ShellEnvironment::from_process())
    }

    /// Open a new PTY-backed shell in `cwd`, optionally choosing a curated
    /// shell id (`default`, `zsh`, `bash`, `sh`; Windows: `pwsh`, `powershell`,
    /// `cmd`).
    ///
    /// `None` and `"default"` preserve the T28 `$SHELL` resolution. Unknown
    /// ids are rejected with `invalid shell` before any PTY is opened; curated
    /// shells that are not installed return a clean "not available" error.
    pub fn open_with_shell(
        &self,
        cwd: &Path,
        cols: u16,
        rows: u16,
        shell: Option<&str>,
    ) -> Result<TerminalInfo, String> {
        self.open_with_shell_in(cwd, cols, rows, shell, &ShellEnvironment::from_process())
    }

    /// [`Self::open_with_shell`] with an explicit environment snapshot (tests
    /// and embedders; avoids process-global `set_var`).
    pub fn open_with_shell_in(
        &self,
        cwd: &Path,
        cols: u16,
        rows: u16,
        shell: Option<&str>,
        env: &ShellEnvironment,
    ) -> Result<TerminalInfo, String> {
        let launch = resolve_shell_choice(shell, self.options.shell.as_ref(), env)?;
        self.open_with_launch(cwd, cols, rows, launch, None)
    }

    pub(crate) fn open_deferred(
        &self,
        cwd: &Path,
        cols: u16,
        rows: u16,
        shell: Option<&str>,
        workspace: &str,
        timeout: Duration,
    ) -> Result<TerminalInfo, String> {
        let launch = resolve_shell_choice(
            shell,
            self.options.shell.as_ref(),
            &ShellEnvironment::from_process(),
        )?;
        self.open_with_launch(cwd, cols, rows, launch, Some((workspace, timeout)))
    }

    pub(crate) fn attach(&self, id: &str, workspace: &str) -> Result<(), String> {
        let mut state = self.shared.lock_state();
        let (_, ready) = state
            .sessions
            .iter_mut()
            .find(|session| session.info.id == id)
            .and_then(|session| session.pending.take_if(|(owner, _)| owner == workspace))
            .ok_or("Terminal is no longer waiting for this project.")?;
        ready
            .send(())
            .map_err(|_| "Terminal startup timed out.".to_owned())
    }

    fn open_with_launch(
        &self,
        cwd: &Path,
        cols: u16,
        rows: u16,
        launch: ShellLaunch,
        deferred: Option<(&str, Duration)>,
    ) -> Result<TerminalInfo, String> {
        let cwd = canonicalize_terminal_cwd(cwd)?;
        let directory = opencode_core::background_shells::BackgroundShells::global()
            .claim_workdir(&cwd)
            .ok_or("This worktree is being removed.")?;
        #[cfg(windows)]
        let cwd = if launch.name == "cmd" {
            opencode_tools::bash::windows_shell_directory(&cwd)
                .map_err(|error| error.to_string())?
        } else {
            cwd
        };
        let (cols, rows) = clamp_size(cols, rows, &self.options.limits);
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let cwd_display = cwd.to_string_lossy().into_owned();

        // Serialize session bookkeeping (limit + title + insertion) so two
        // concurrent opens can never exceed the limit.
        let mut state = self.shared.lock_state();
        // Check under the registration lock. A concurrent exit will either
        // observe this launch in close_all or prevent it reaching the PTY.
        if self.retired.load(Ordering::Acquire) {
            return Err("The terminal manager is shutting down.".to_owned());
        }
        if state.sessions.len() >= self.options.limits.max_sessions {
            return Err(format!(
                "Terminal limit reached ({} sessions). Close a terminal and try again.",
                self.options.limits.max_sessions
            ));
        }
        state.next_title = state.next_title.saturating_add(1);
        let title = format!("Terminal {}", state.next_title);
        let id = Uuid::new_v4().to_string();

        let cmd = build_shell_command(&launch, &cwd);
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(size)
            .map_err(|error| format!("failed to open a PTY: {error}"))?;
        let PtyPair { slave, master } = pair;
        let mut child = match slave.spawn_command(cmd) {
            Ok(child) => child,
            Err(error) => return Err(format!("failed to start {}: {error}", launch.name)),
        };
        // Close our copy of the slave side so the reader observes EOF once the
        // shell (and everything attached to the terminal) exits.
        drop(slave);
        let process_id = child.process_id();
        let process_group = process_group_of(process_id);
        #[cfg(windows)]
        let job = opencode_tools::bash::ProcessTree::from_child(child.as_ref());

        let writer = match master.take_writer() {
            Ok(writer) => writer,
            Err(error) => {
                let _ = abort_spawned_child(&mut child, process_group, master);
                return Err(format!("failed to open the terminal input stream: {error}"));
            }
        };
        // portable-pty uses PSEUDOCONSOLE_INHERIT_CURSOR. The webview may
        // not yet be listening, so satisfy ConPTY's startup query here.
        #[cfg(windows)]
        let writer = {
            let mut writer = writer;
            if let Err(error) = writer.write_all(b"\x1b[1;1R").and_then(|()| writer.flush()) {
                let _ = abort_spawned_child(&mut child, process_group, (writer, master));
                return Err(format!("failed to initialize the terminal cursor: {error}"));
            }
            writer
        };
        let master = Arc::new(Mutex::new(master));
        let reader = match make_reader(&master) {
            Ok(reader) => reader,
            Err(error) => {
                let _ = abort_spawned_child(&mut child, process_group, (writer, master));
                return Err(format!(
                    "failed to open the terminal output stream: {error}"
                ));
            }
        };
        let killer = child.clone_killer();
        let stop = Arc::new(AtomicBool::new(false));
        let info = TerminalInfo {
            id: id.clone(),
            title,
            cwd: cwd_display,
            shell: launch.name,
        };
        let (pending, barrier) = match deferred {
            Some((workspace, timeout)) => {
                let (ready, wait) = mpsc::channel();
                (Some((workspace.to_owned(), ready)), Some((wait, timeout)))
            }
            None => (None, None),
        };
        let process = ShellProcess {
            group: process_group,
            #[cfg(unix)]
            state: Arc::default(),
        };
        let session = Session {
            link_scope: None,
            pending,
            #[cfg(windows)]
            _job: job,
            info: info.clone(),
            master,
            writer: Arc::new(Mutex::new(writer)),
            killer,
            stop: Arc::clone(&stop),
            process: process.clone(),
        };
        // Publish the reader count before close_all can remove this session.
        // Otherwise app exit can observe zero readers before the thread starts.
        self.shared.reader_started();

        let shared = Arc::clone(&self.shared);
        let reader_id = id.clone();
        let reader_stop = Arc::clone(&stop);
        let reader_directory = Arc::clone(&directory);
        // Keep registration locked until the worker owns the child. A failed
        // launch must never expose a stale shell ID or an unowned killer.
        let spawn_result = start_reader(child, process_group, session, |receive| {
            thread::Builder::new()
                .name(format!("tc-terminal-{id}"))
                .spawn(move || {
                    let Ok(mut child) = receive.recv() else {
                        return;
                    };
                    if let Some((wait, timeout)) = barrier {
                        // Never hold the registry or a PTY lock while waiting.
                        // A lost webview must not leave an unreachable shell or
                        // keep a directory reservation indefinitely.
                        let result = wait.recv_timeout(timeout);
                        drop(wait);
                        if matches!(result, Err(mpsc::RecvTimeoutError::Timeout)) {
                            reader_stop.store(true, Ordering::SeqCst);
                            #[cfg(unix)]
                            let mut exit = process.state.lock().unwrap_or_else(|e| e.into_inner());
                            #[cfg(unix)]
                            if exit.cleanup.is_none() {
                                exit.cleanup = process.group.and_then(descendants::Cleanup::hangup);
                            }
                            kill_group(process.group);
                            let _ = child.kill();
                            #[cfg(unix)]
                            {
                                // portable-pty's kill may itself have reaped it.
                                exit.finished = true;
                            }
                        }
                    }
                    // Close removes a tab before the shell actually exits. Keep
                    // its directory claimed until the reader has reaped it.
                    run_reader(
                        shared,
                        reader_id,
                        reader,
                        child,
                        reader_stop,
                        process,
                        reader_directory,
                    );
                })
                .map(drop)
        });
        match spawn_result {
            Ok(session) => state.sessions.push(session),
            Err((error, status)) => {
                stop.store(true, Ordering::SeqCst);
                drop(state);
                self.shared.reader_finished();
                let warning = if status.is_none() {
                    "; shell exit unconfirmed"
                } else {
                    ""
                };
                return Err(format!(
                    "failed to start the terminal reader: {error}{warning}"
                ));
            }
        }
        drop(state);
        Ok(info)
    }

    /// Send UTF-8 input (keystrokes, paste, control sequences) to a terminal.
    pub fn write(&self, id: &str, data: &str) -> Result<(), String> {
        if data.len() > MAX_WRITE_BYTES {
            return Err(format!(
                "terminal input is too large ({} bytes; limit {MAX_WRITE_BYTES})",
                data.len()
            ));
        }
        let writer = {
            let state = self.shared.lock_state();
            state
                .sessions
                .iter()
                .find(|session| session.info.id == id && session.pending.is_none())
                .map(|session| Arc::clone(&session.writer))
                .ok_or_else(|| format!("terminal `{id}` is not running"))?
        };
        let mut writer = match writer.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        writer
            .write_all(data.as_bytes())
            .and_then(|()| writer.flush())
            .map_err(|error| format!("failed to write to terminal `{id}`: {error}"))
    }

    /// Resize a terminal's PTY (`SIGWINCH` is delivered by the kernel).
    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let master = {
            let state = self.shared.lock_state();
            state
                .sessions
                .iter()
                .find(|session| session.info.id == id && session.pending.is_none())
                .map(|session| Arc::clone(&session.master))
                .ok_or_else(|| format!("terminal `{id}` is not running"))?
        };
        let (cols, rows) = clamp_size(cols, rows, &self.options.limits);
        let master = match master.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| format!("failed to resize terminal `{id}`: {error}"))
    }

    /// Live terminals in creation order.
    pub fn list(&self) -> Vec<TerminalInfo> {
        let state = self.shared.lock_state();
        state
            .sessions
            .iter()
            .map(|session| session.info.clone())
            .collect()
    }

    /// Close one terminal: hang up the shell, stop its reader and remove it.
    /// Returns `false` when the id is unknown (already exited or closed).
    pub fn close(&self, id: &str) -> bool {
        let Some(session) = self.shared.take_session(id) else {
            return false;
        };
        terminate_session(session);
        true
    }

    /// Close every live terminal (workspace switch / app exit).
    pub fn close_all(&self) -> usize {
        let ids: Vec<String> = {
            let state = self.shared.lock_state();
            state
                .sessions
                .iter()
                .map(|session| session.info.id.clone())
                .collect()
        };
        let mut closed = 0;
        for id in ids {
            if self.close(&id) {
                closed += 1;
            }
        }
        closed
    }

    /// App exit only. Ordinary close_all (including workspace switches) must
    /// leave the manager reusable. PTY teardown and the condition variable
    /// wait belong on a worker, outside the async runtime and UI thread.
    pub(crate) fn begin_shutdown(
        self: &Arc<Self>,
        timeout: Duration,
    ) -> tokio::task::JoinHandle<bool> {
        self.retired.store(true, Ordering::Release);
        let manager = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            manager.close_all();
            manager.wait_until_idle(timeout)
        })
    }

    /// Wait until every reader thread has finished (bounded by `timeout`).
    /// Returns `true` when all shells have exited and been reaped.
    pub fn wait_until_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut count = match self.shared.active_readers.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        while *count > 0 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, timed_out) = match self.shared.idle.wait_timeout(count, remaining) {
                Ok(result) => result,
                Err(poisoned) => poisoned.into_inner(),
            };
            count = next;
            if timed_out.timed_out() && *count > 0 {
                return false;
            }
        }
        true
    }
}

/// Resolve and validate the terminal working directory.
///
/// `requested` is optional. When absent the canonical workspace root is used.
/// When present it may be absolute or workspace-relative, but must
/// canonicalize to a directory inside `workspace` (symlink escapes rejected).
pub fn resolve_terminal_cwd(workspace: &Path, requested: Option<&str>) -> Result<PathBuf, String> {
    let root = canonicalize_terminal_cwd(workspace)?;
    let Some(raw) = requested.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(root);
    };
    let candidate = PathBuf::from(raw);
    let candidate = if candidate.is_absolute() {
        candidate
    } else {
        root.join(candidate)
    };
    let canonical = std::fs::canonicalize(&candidate).map_err(|_| {
        format!("terminal working directory `{raw}` was not found or cannot be opened")
    })?;
    if !canonical.starts_with(&root) {
        return Err("terminal working directory must be inside the active workspace".to_owned());
    }
    if !canonical.is_dir() {
        return Err(format!(
            "terminal working directory `{raw}` is not a directory"
        ));
    }
    Ok(canonical)
}

/// Canonicalize a directory for use as a terminal's cwd.
pub fn canonicalize_terminal_cwd(cwd: &Path) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(cwd).map_err(|error| {
        format!(
            "terminal working directory `{}` is not available: {error}",
            cwd.display()
        )
    })?;
    if !canonical.is_dir() {
        return Err(format!(
            "terminal working directory `{}` is not a directory",
            canonical.display()
        ));
    }
    Ok(canonical)
}

/// Clamp a requested terminal size into the configured PTY range.
pub fn clamp_size(cols: u16, rows: u16, limits: &TerminalLimits) -> (u16, u16) {
    (
        cols.clamp(
            limits.min_cols.max(1),
            limits.max_cols.max(limits.min_cols.max(1)),
        ),
        rows.clamp(limits.min_rows, limits.max_rows.max(limits.min_rows)),
    )
}

/// Base64-encode raw bytes with the standard alphabet and `=` padding.
///
/// Hand-rolled so the terminal backend needs no extra crate beyond the
/// workspace-pinned dependencies. The frontend decodes into a `Uint8Array`
/// and hands it straight to `xterm.write`.
pub fn encode_base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = u32::from(chunk.get(1).copied().unwrap_or(0));
        let third = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (first << 16) | (second << 8) | third;
        encoded.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        encoded.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            encoded.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            encoded.push('=');
        }
        if chunk.len() > 2 {
            encoded.push(ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            encoded.push('=');
        }
    }
    encoded
}

// ---------------------------------------------------------------------------
// Shell resolution and environment hygiene
// ---------------------------------------------------------------------------

/// All shell ids accepted by `terminal_open` (`default` + curated names).
pub fn allowed_shell_ids() -> &'static [&'static str] {
    ALLOWED_SHELL_IDS
}

/// Clean error for anything outside the curated allowlist.
///
/// The rejected value is never echoed (it is untrusted input and may contain
/// control characters or look like a command line).
fn invalid_shell_error() -> String {
    format!(
        "invalid shell: expected one of {}",
        ALLOWED_SHELL_IDS.join(", ")
    )
}

/// Clean error for a curated shell that is not installed / not on `PATH`.
fn unavailable_shell_error(name: &str) -> String {
    format!("terminal shell `{name}` is not available (not found on PATH)")
}

/// Strip control/bidi characters and collapse whitespace for display.
fn sanitize_display_text(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let is_bidi = matches!(
            ch,
            '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        );
        if is_bidi {
            continue;
        }
        if ch.is_control() {
            if ch.is_whitespace() {
                cleaned.push(' ');
            }
            continue;
        }
        cleaned.push(ch);
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Sanitize + bound a display fragment (`label` / `path`) for shell payloads.
pub fn sanitize_shell_text(raw: &str, max_chars: usize) -> String {
    let cleaned = sanitize_display_text(raw);
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let mut out: String = cleaned.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn display_path(path: &Path) -> String {
    sanitize_shell_text(&path.to_string_lossy(), SHELL_DISPLAY_MAX_CHARS)
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

/// Look up a curated shell name on `PATH`.
///
/// Only the fixed allowlist names are accepted (no separators, `..`, flags or
/// spaces), and only absolute `PATH` directories are searched so a
/// workspace-relative `PATH=.` entry can never inject a shell binary. Returns
/// the first executable regular file.
fn find_shell_on_path(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    if !CURATED_SHELL_IDS.contains(&name) {
        return None;
    }
    let path_env = path_env?;
    for directory in std::env::split_paths(path_env) {
        if !directory.is_absolute() {
            continue;
        }
        let candidates = vec![directory.join(name)];
        #[cfg(windows)]
        let candidates = {
            let mut candidates = candidates;
            candidates.push(directory.join(format!("{name}.exe")));
            candidates
        };
        for candidate in candidates {
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Resolve the default login shell using an explicit environment snapshot.
fn resolve_default_shell(env: &ShellEnvironment) -> ShellLaunch {
    #[cfg(unix)]
    {
        resolve_unix_shell_with(env)
    }
    #[cfg(windows)]
    {
        resolve_windows_shell_with(env)
    }
}

#[cfg(unix)]
fn resolve_unix_shell_with(env: &ShellEnvironment) -> ShellLaunch {
    let from_env = env
        .shell
        .as_deref()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| is_executable_file(path));
    let program = from_env
        .or_else(|| {
            ["/bin/zsh", "/bin/bash", "/bin/sh"]
                .into_iter()
                .map(PathBuf::from)
                .find(|path| is_executable_file(path))
        })
        .unwrap_or_else(|| PathBuf::from("sh"));
    let name = program
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sh".to_owned());
    // `-l` makes it a login shell; with a PTY as stdin/stdout it is also
    // interactive, so it sources the user's real startup files.
    ShellLaunch {
        program,
        args: vec!["-l".to_owned()],
        name,
    }
}

#[cfg(windows)]
fn resolve_windows_shell_with(env: &ShellEnvironment) -> ShellLaunch {
    if let Some(program) = find_shell_on_path("pwsh", env.path.as_deref()) {
        return ShellLaunch {
            program,
            args: vec!["-NoLogo".to_owned()],
            name: "pwsh".to_owned(),
        };
    }
    if let Some(program) = find_shell_on_path("powershell", env.path.as_deref()) {
        return ShellLaunch {
            program,
            args: vec!["-NoLogo".to_owned()],
            name: "powershell".to_owned(),
        };
    }
    let program = env
        .comspec
        .clone()
        .filter(|value| Path::new(value).is_absolute())
        .map(PathBuf::from)
        .or_else(|| find_shell_on_path("cmd", env.path.as_deref()))
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
    ShellLaunch {
        program,
        args: vec!["/D".to_owned()],
        name: "cmd".to_owned(),
    }
}

/// Resolve a curated shell id (`zsh`, `bash`, `sh`, …) on `PATH`.
#[cfg(unix)]
fn curated_shell_launch(name: &str, env: &ShellEnvironment) -> Result<ShellLaunch, String> {
    let program = find_shell_on_path(name, env.path.as_deref())
        .ok_or_else(|| unavailable_shell_error(name))?;
    Ok(ShellLaunch {
        program,
        // Same login/interactive semantics as the default Unix shell.
        args: vec!["-l".to_owned()],
        name: name.to_owned(),
    })
}

/// Resolve a curated Windows shell id (`pwsh`, `powershell`, `cmd`) on `PATH`.
#[cfg(windows)]
fn curated_shell_launch(name: &str, env: &ShellEnvironment) -> Result<ShellLaunch, String> {
    let program = find_shell_on_path(name, env.path.as_deref())
        .ok_or_else(|| unavailable_shell_error(name))?;
    let args = match name {
        "pwsh" | "powershell" => vec!["-NoLogo".to_owned()],
        "cmd" => vec!["/D".to_owned()],
        _ => return Err(invalid_shell_error()),
    };
    Ok(ShellLaunch {
        program,
        args,
        name: name.to_owned(),
    })
}

fn default_shell_launch(
    override_launch: Option<&ShellLaunch>,
    env: &ShellEnvironment,
) -> ShellLaunch {
    override_launch
        .cloned()
        .unwrap_or_else(|| resolve_default_shell(env))
}

/// Resolve the shell to spawn for a `terminal_open` request.
///
/// * `None` / `"default"` → the T28 default resolution (or a pinned test
///   override), unchanged.
/// * a curated id → resolved by name on `PATH`; anything else is rejected with
///   `invalid shell` before a PTY or process is created.
fn resolve_shell_choice(
    requested: Option<&str>,
    override_launch: Option<&ShellLaunch>,
    env: &ShellEnvironment,
) -> Result<ShellLaunch, String> {
    let Some(id) = requested else {
        return Ok(default_shell_launch(override_launch, env));
    };
    if id == DEFAULT_SHELL_ID {
        return Ok(default_shell_launch(override_launch, env));
    }
    if !ALLOWED_SHELL_IDS.contains(&id) {
        return Err(invalid_shell_error());
    }
    curated_shell_launch(id, env)
}

/// Resolve the default shell's label, availability and resolved path.
fn default_shell_info(
    launch: &ShellLaunch,
    env: &ShellEnvironment,
) -> (String, bool, Option<String>) {
    let resolved = if launch.program.is_absolute() {
        is_executable_file(&launch.program).then(|| launch.program.clone())
    } else {
        launch
            .program
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| find_shell_on_path(name, env.path.as_deref()))
    };
    let Some(resolved_path) = resolved else {
        return ("Default (not found)".to_owned(), false, None);
    };
    let shown_path = display_path(&resolved_path);
    #[cfg(unix)]
    let from_env = env
        .shell
        .as_deref()
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty() && is_executable_file(path))
        .map(|path| path == launch.program)
        .unwrap_or(false);
    #[cfg(windows)]
    let from_env = false;
    let label = if from_env {
        format!("Default ($SHELL: {shown_path})")
    } else {
        format!(
            "Default ({}: {shown_path})",
            sanitize_shell_text(&launch.name, 40)
        )
    };
    (label, true, Some(shown_path))
}

/// Discover the selectable terminal shells for the current process.
///
/// Always returns exactly `default` followed by the curated names in fixed
/// order; never arbitrary shells and never raw user input. `available` is
/// determined by resolving an executable on `PATH` / `$SHELL`; labels and
/// paths are control-character-stripped and length-bounded.
pub fn discover_terminal_shells(env: &ShellEnvironment) -> Vec<TerminalShellInfo> {
    let default_launch = resolve_default_shell(env);
    let (default_label, default_available, default_path) = default_shell_info(&default_launch, env);
    let mut shells = Vec::with_capacity(ALLOWED_SHELL_IDS.len());
    shells.push(TerminalShellInfo {
        id: DEFAULT_SHELL_ID.to_owned(),
        label: default_label,
        available: default_available,
        path: default_path,
    });
    for id in CURATED_SHELL_IDS {
        let resolved = find_shell_on_path(id, env.path.as_deref());
        let available = resolved.is_some();
        shells.push(TerminalShellInfo {
            id: (*id).to_owned(),
            label: (*id).to_owned(),
            available,
            path: resolved.as_deref().filter(|_| available).map(display_path),
        });
    }
    shells
}

/// Build the shell invocation: cwd, terminal environment, scrubbed keys.
fn build_shell_command(launch: &ShellLaunch, cwd: &Path) -> CommandBuilder {
    let mut builder = CommandBuilder::new(&launch.program);
    for arg in &launch.args {
        builder.arg(arg);
    }
    builder.cwd(cwd);
    configure_terminal_env(&mut builder);
    builder
}

// A shell started in the workbench is not attached to the emulator that
// launched TruongCode. Shell hooks can issue private escape sequences or
// control a different session if they still see that session's identity.
fn parent_terminal_marker(key: &OsStr) -> bool {
    let key = key.to_string_lossy();
    #[cfg(windows)]
    let key = key.to_ascii_uppercase();
    matches!(
        &*key,
        "TERM_PROGRAM"
            | "TERM_PROGRAM_VERSION"
            | "TERM_SESSION_ID"
            | "LC_TERMINAL"
            | "LC_TERMINAL_VERSION"
            | "TERMINAL_EMULATOR"
            | "WT_SESSION"
            | "WT_PROFILE_ID"
            | "VSCODE_INJECTION"
            | "VSCODE_SHELL_INTEGRATION"
            | "VSCODE_NONCE"
    ) || [
        "WARP_",
        "ITERM_",
        "ITERM2_",
        "KITTY_",
        "KONSOLE_",
        "WEZTERM_",
        "GHOSTTY_",
        "ALACRITTY_",
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
}

fn configure_terminal_env(builder: &mut CommandBuilder) {
    // portable-pty can also import registry values on Windows. Keep
    // VSCODE_GIT_* as an inherited GIT_ASKPASS may still require them.
    let foreign: Vec<_> = builder
        .iter_full_env_as_str()
        .filter(|(name, _)| parent_terminal_marker(OsStr::new(name)))
        .map(|(name, _)| name.to_owned())
        .collect();
    for name in foreign {
        builder.env_remove(name);
    }
    // The string iterator skips entries with non-UTF-8 values.
    for (name, value) in std::env::vars_os() {
        if (name.to_str().is_none() || value.to_str().is_none()) && parent_terminal_marker(&name) {
            builder.env_remove(name);
        }
    }
    builder.env("TERM", "xterm-256color");
    builder.env("COLORTERM", "truecolor");
    builder.env("TERM_PROGRAM", "TruongCode");
    opencode_tools::bash::scrub_inherited_pty_env(builder);
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    const PARENT: &[&str] = &[
        "TERM_PROGRAM_VERSION",
        "TERM_SESSION_ID",
        "LC_TERMINAL",
        "LC_TERMINAL_VERSION",
        "TERMINAL_EMULATOR",
        "WT_SESSION",
        "WT_PROFILE_ID",
        "VTE_VERSION",
        "WARP_IS_LOCAL_SHELL_SESSION",
        "ITERM_PROFILE",
        "ITERM2_SQUELCH_MARK",
        "KITTY_WINDOW_ID",
        "KONSOLE_DBUS_SERVICE",
        "WEZTERM_PANE",
        "GHOSTTY_RESOURCES_DIR",
        "ALACRITTY_SOCKET",
        "VSCODE_INJECTION",
        "VSCODE_SHELL_INTEGRATION",
        "VSCODE_NONCE",
    ];
    const USER: &[&str] = &[
        "VSCODE_GIT_IPC_HANDLE",
        "VSCODE_GIT_ASKPASS_NODE",
        "GIT_ASKPASS",
        "SSH_AUTH_SOCK",
        "SHELL",
        "LC_CTYPE",
        "WT_SESSION_COUNT",
        "TERM_PROGRAMMING",
        "VTE_VERSION_EXTRA",
    ];

    #[test]
    fn embedded_shell_discards_outer_identity_but_preserves_askpass() {
        let mut builder = CommandBuilder::new("shell");
        builder.env_clear();
        for name in PARENT
            .iter()
            .chain(USER)
            .chain(&["TERM_PROGRAM", "TERM", "COLORTERM"])
        {
            builder.env(name, "parent");
        }
        #[cfg(windows)]
        {
            builder.env("kItTy_wInDoW_Id", "alias");
            builder.env("vTe_vErSiOn", "alias");
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            builder.env("VTE_VERSION", std::ffi::OsString::from_vec(vec![0xff]));
            builder.env("vte_version", "lowercase");
        }
        builder.env("TC_TEST_UNICODE", "環境🌊");
        configure_terminal_env(&mut builder);
        #[cfg(unix)]
        assert_eq!(
            builder.get_env("vte_version"),
            Some(OsStr::new("lowercase"))
        );
        assert_eq!(
            builder.get_env("TC_TEST_UNICODE"),
            Some(OsStr::new("環境🌊"))
        );
        for name in PARENT {
            assert_eq!(builder.get_env(name), None, "{name}");
        }
        for name in USER {
            assert_eq!(builder.get_env(name), Some(OsStr::new("parent")), "{name}");
        }
        assert_eq!(builder.get_env("TERM"), Some(OsStr::new("xterm-256color")));
        assert_eq!(builder.get_env("COLORTERM"), Some(OsStr::new("truecolor")));
        assert_eq!(
            builder.get_env("TERM_PROGRAM"),
            Some(OsStr::new("TruongCode"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn pty_child_announces_only_the_embedded_terminal() {
        let mut builder = CommandBuilder::new("/bin/sh");
        builder.args([
            "-c",
            r#"
            test "$TERM_PROGRAM" = TruongCode &&
            test "$TERM" = xterm-256color &&
            test "$COLORTERM" = truecolor &&
            test -z "${VTE_VERSION+x}" &&
            test -z "$TERM_PROGRAM_VERSION$LC_TERMINAL$KITTY_PID$VSCODE_INJECTION" &&
            test "$VSCODE_GIT_IPC_HANDLE" = keep-me
        "#,
        ]);
        for name in [
            "TERM_PROGRAM",
            "TERM_PROGRAM_VERSION",
            "VTE_VERSION",
            "LC_TERMINAL",
            "KITTY_PID",
            "VSCODE_INJECTION",
        ] {
            builder.env(name, "outer");
        }
        builder.env("VSCODE_GIT_IPC_HANDLE", "keep-me");
        configure_terminal_env(&mut builder);
        let pair = native_pty_system().openpty(PtySize::default()).unwrap();
        let mut child = pair.slave.spawn_command(builder).unwrap();
        drop(pair.slave);
        assert!(child.wait().unwrap().success());
    }
}

// ---------------------------------------------------------------------------
// Reader thread: PTY bytes -> event sink, then child wait + reap
// ---------------------------------------------------------------------------

/// How the reader thread obtains bytes.
enum Reader {
    /// Unix: poll the PTY master descriptor with a stop-aware timeout while
    /// holding an `Arc` to the master so the descriptor stays valid.
    #[cfg(unix)]
    Fd {
        fd: libc::c_int,
        /// RAII-only: keeps the master descriptor alive while the reader polls it.
        _keepalive: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    },
    /// Blocking `Read` fallback (Windows ConPTY and Unix without a raw fd).
    Blocking(Box<dyn Read + Send>),
}

enum ReaderChunk {
    Data(usize),
    Eof,
    Stop,
}

fn make_reader(master: &Arc<Mutex<Box<dyn MasterPty + Send>>>) -> Result<Reader, String> {
    let lock_master = || match master.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    #[cfg(unix)]
    {
        let raw_fd = lock_master().as_raw_fd();
        if let Some(fd) = raw_fd {
            // The reader thread keeps the master alive (via `keepalive`) for
            // as long as it polls the raw descriptor, so the descriptor can
            // never be recycled by another open while a poll is in flight.
            return Ok(Reader::Fd {
                fd,
                _keepalive: Arc::clone(master),
            });
        }
    }
    let reader = lock_master()
        .try_clone_reader()
        .map_err(|error| error.to_string())?;
    Ok(Reader::Blocking(reader))
}

impl Reader {
    fn read(&mut self, buffer: &mut [u8], stop: &AtomicBool) -> ReaderChunk {
        match self {
            #[cfg(unix)]
            Reader::Fd { fd, .. } => {
                let mut descriptor = libc::pollfd {
                    fd: *fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                loop {
                    if stop.load(Ordering::Relaxed) {
                        return ReaderChunk::Stop;
                    }
                    // SAFETY: `descriptor` is a valid pollfd for this call.
                    let ready = unsafe { libc::poll(&mut descriptor, 1, READER_POLL_MS) };
                    if ready < 0 {
                        if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                        {
                            continue;
                        }
                        return ReaderChunk::Eof;
                    }
                    if ready == 0 {
                        continue;
                    }
                    let events = descriptor.revents;
                    if events & libc::POLLNVAL != 0 {
                        return ReaderChunk::Eof;
                    }
                    if events & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
                        continue;
                    }
                    // SAFETY: `buffer` is valid for `buffer.len()` writes and
                    // `fd` is the live PTY master kept alive by `keepalive`.
                    let count =
                        unsafe { libc::read(*fd, buffer.as_mut_ptr().cast(), buffer.len()) };
                    if count > 0 {
                        return ReaderChunk::Data(count as usize);
                    }
                    if count == 0 {
                        return ReaderChunk::Eof;
                    }
                    let error = std::io::Error::last_os_error();
                    if error.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    // EIO on a PTY master means the slave side has been closed.
                    return ReaderChunk::Eof;
                }
            }
            Reader::Blocking(reader) => loop {
                if stop.load(Ordering::Relaxed) {
                    return ReaderChunk::Stop;
                }
                match reader.read(buffer) {
                    Ok(0) => return ReaderChunk::Eof,
                    Ok(count) => return ReaderChunk::Data(count),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return ReaderChunk::Eof,
                }
            },
        }
    }
}

type PtyChild = Box<dyn Child + Send + Sync>;

/// Keep ownership in the launching thread until the reader has started.
/// A failed `thread::spawn` drops the closure without running its cleanup.
fn start_reader<H>(
    child: PtyChild,
    process_group: Option<ProcessGroup>,
    handles: H,
    spawn: impl FnOnce(mpsc::Receiver<PtyChild>) -> std::io::Result<()>,
) -> Result<H, (std::io::Error, Option<portable_pty::ExitStatus>)> {
    let (send, receive) = mpsc::sync_channel(1);
    let (error, mut child) = match spawn(receive) {
        Err(error) => (error, child),
        Ok(()) => match send.send(child) {
            Ok(()) => return Ok(handles),
            Err(error) => (
                std::io::Error::other("reader stopped during startup"),
                error.0,
            ),
        },
    };
    let status = abort_spawned_child(&mut child, process_group, handles);
    Err((error, status))
}

#[cfg(test)]
mod reader_startup_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_deferred_prompt_that_never_attaches_still_reports_its_shell_exit() {
        struct Events(mpsc::Sender<TerminalExitEvent>);
        impl TerminalEventSink for Events {
            fn output(&self, _: &TerminalOutputEvent) {
                panic!("unattached terminal output was published");
            }
            fn exit(&self, event: &TerminalExitEvent) {
                self.0.send(event.clone()).unwrap();
            }
        }
        let (tx, rx) = mpsc::channel();
        let manager = TerminalManager::new(Arc::new(Events(tx)));
        let directory = tempfile::tempdir().unwrap();
        let launch = ShellLaunch::new(
            "/bin/sh",
            &[
                "-c",
                r#"trap '' HUP; printf 'prompt> '; printf '%s' "$$" > ready; read line"#,
            ],
            "sh",
        );
        let info = manager
            .open_with_launch(
                directory.path(),
                80,
                24,
                launch,
                Some(("test", Duration::from_secs(1))),
            )
            .unwrap();
        let pid = manager.shared.lock_state().sessions[0]
            .process
            .group
            .unwrap();
        let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            std::fs::read_to_string(directory.path().join("ready")).unwrap(),
            pid.to_string()
        );
        assert_eq!(event.id, info.id);
        assert!(event.signal.is_some(), "missing reaped status: {event:?}");
        assert!(manager.wait_until_idle(Duration::from_secs(2)));
        assert!(manager.list().is_empty());
    }

    #[test]
    fn failed_reader_spawn_and_lost_handoff_reap_the_pty_child() {
        for started in [false, true] {
            #[cfg(unix)]
            let directory = tempfile::tempdir().unwrap();
            #[cfg(unix)]
            let mut command = {
                let mut shell = CommandBuilder::new("/bin/sh");
                shell.cwd(directory.path());
                shell.args([
                    "-c",
                    r#"trap '' HUP; printf 'prompt> '; printf '%s' "$$" > ready; read line"#,
                ]);
                shell
            };
            #[cfg(windows)]
            let mut command = {
                let cmd = curated_shell_launch("cmd", &ShellEnvironment::from_process()).unwrap();
                let mut shell = CommandBuilder::new(cmd.program);
                shell.args(["/D", "/S", "/C", "set /p line="]);
                shell
            };
            configure_terminal_env(&mut command);
            let pair = native_pty_system().openpty(PtySize::default()).unwrap();
            let mut child = pair.slave.spawn_command(command).unwrap();
            drop(pair.slave);
            #[cfg(windows)]
            let _writer = {
                let mut writer = pair.master.take_writer().unwrap();
                writer.write_all(b"\x1b[1;1R").unwrap();
                writer.flush().unwrap();
                writer
            };
            #[cfg(unix)]
            {
                let marker = directory.path().join("ready");
                let pid = child.process_id().unwrap().to_string();
                let deadline = Instant::now() + Duration::from_secs(2);
                while std::fs::read_to_string(&marker).as_deref().ok() != Some(pid.as_str()) {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(5));
                }
            }
            assert!(child.try_wait().unwrap().is_none());
            let group = process_group_of(child.process_id());
            let before = Instant::now();
            let Err((error, status)) = start_reader(child, group, pair.master, |receive| {
                drop(receive);
                if started {
                    Ok(())
                } else {
                    Err(std::io::Error::other("spawn rejected"))
                }
            }) else {
                panic!("rejected worker was registered");
            };
            assert!(before.elapsed() < KILL_REAP_GRACE);
            assert_eq!(
                error.to_string(),
                if started {
                    "reader stopped during startup"
                } else {
                    "spawn rejected"
                }
            );
            assert!(status.is_some(), "shell exit was never collected");
        }
    }
}

/// Owned reader loop: drains the PTY into output events, waits for the child,
/// removes the session and emits the exit event.
fn run_reader(
    shared: Arc<Shared>,
    id: String,
    reader: Reader,
    mut child: Box<dyn Child + Send + Sync>,
    stop: Arc<AtomicBool>,
    process: ShellProcess,
    directory: Arc<PathBuf>,
) {
    #[cfg(unix)]
    let status = {
        drain_output(&shared, &id, reader, &stop);
        // A deferred launch can time out without an explicit close. Release
        // its unread master before waiting for the shell to finish exiting.
        if stop.load(Ordering::SeqCst) {
            drop(shared.take_session(&id));
        }
        let status = wait_for_child(&mut child, &stop, &process);
        let cleanup = process
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cleanup
            .take();
        if let Some(cleanup) = cleanup {
            cleanup.finish();
        }
        drop(shared.take_session(&id));
        status
    };
    // ConPTY can keep the output pipe open after the shell exits. Wait on
    // the child independently, then close the master outside the session
    // lock while a reader drains the remaining bytes through EOF.
    #[cfg(windows)]
    let status = thread::scope(|scope| {
        let output = thread::Builder::new()
            .name("tc-conpty-output".into())
            .spawn_scoped(scope, || drain_output(&shared, &id, reader, &stop));
        let status = if output.is_err() {
            abort_spawned_child(&mut child, process.group, ())
        } else {
            child.wait().ok()
        };
        drop(shared.take_session(&id));
        status
    });
    let exit = match &status {
        Some(status) => match status.signal() {
            Some(signal) => TerminalExitEvent {
                id: id.clone(),
                code: None,
                signal: Some(signal.to_owned()),
            },
            None => TerminalExitEvent {
                id: id.clone(),
                code: Some(status.exit_code()),
                signal: None,
            },
        },
        None => TerminalExitEvent {
            id: id.clone(),
            code: None,
            signal: None,
        },
    };
    drop(directory);
    shared.sink.exit(&exit);
    shared.reader_finished();
}

fn drain_output(shared: &Shared, id: &str, mut reader: Reader, stop: &AtomicBool) {
    let mut buffer = [0_u8; READ_CHUNK_BYTES];
    // Closing the pseudoconsole can itself block until its output drains.
    #[cfg(windows)]
    let drain = AtomicBool::new(false);
    #[cfg(windows)]
    let read_stop = &drain;
    #[cfg(unix)]
    let read_stop = stop;
    while let ReaderChunk::Data(count) = reader.read(&mut buffer, read_stop) {
        if !stop.load(Ordering::Relaxed) {
            shared.sink.output(&TerminalOutputEvent {
                id: id.to_owned(),
                data_base64: encode_base64(&buffer[..count]),
            });
        }
    }
}

/// Wait for the shell to exit, escalating to a forced kill if it ignores the
/// hangup or hangs after the PTY closes.
#[cfg(unix)]
fn wait_for_child(
    child: &mut PtyChild,
    stop: &AtomicBool,
    process: &ShellProcess,
) -> Option<portable_pty::ExitStatus> {
    let grace = if stop.load(Ordering::Relaxed) {
        HANGUP_GRACE
    } else {
        NATURAL_EXIT_GRACE
    };
    let mut deadline = Instant::now() + grace;
    let mut escalated = false;
    loop {
        let mut exit = process.state.lock().unwrap_or_else(|e| e.into_inner());
        match child.try_wait() {
            Ok(Some(status)) => {
                exit.finished = true;
                return Some(status);
            }
            Ok(None) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => {
                exit.finished = true;
                return None;
            }
        }
        if Instant::now() >= deadline {
            if escalated || exit.finished {
                exit.finished = true;
                return None;
            }
            kill_group(process.group);
            escalated = true;
            deadline = Instant::now() + KILL_REAP_GRACE;
        }
        drop(exit);
        thread::sleep(Duration::from_millis(10));
    }
}

/// Remove a session's input stream and request shutdown. On Unix the
/// same reader that owns the child finishes cleanup of verified jobs.
fn terminate_session(mut session: Session) {
    session.stop.store(true, Ordering::SeqCst);
    drop(session.pending.take());
    let foreground = foreground_group(&session.master);
    #[cfg(unix)]
    {
        let mut exit = session
            .process
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !exit.finished {
            if let Some(group) = session.process.group {
                exit.cleanup = descendants::Cleanup::hangup(group);
                hangup_group(Some(group), foreground);
                let _ = session.killer.kill();
            }
        }
    }
    #[cfg(not(unix))]
    {
        hangup_group(session.process.group, foreground);
        let _ = session.killer.kill();
    }
}

/// Best-effort cleanup when terminal setup failed before a waiter took over.
fn abort_spawned_child<H>(
    child: &mut PtyChild,
    process_group: Option<ProcessGroup>,
    handles: H,
) -> Option<portable_pty::ExitStatus> {
    opencode_tools::bash::abort_pty_startup(child.as_mut(), KILL_REAP_GRACE, handles, || {
        kill_group(process_group);
    })
}

#[cfg(unix)]
fn process_group_of(process_id: Option<u32>) -> Option<ProcessGroup> {
    let pid = process_id?;
    let group = libc::pid_t::try_from(pid).ok()?;
    descendants::valid(group).then_some(group)
}

#[cfg(not(unix))]
fn process_group_of(process_id: Option<u32>) -> Option<ProcessGroup> {
    process_id
}

#[cfg(unix)]
fn foreground_group(master: &Arc<Mutex<Box<dyn MasterPty + Send>>>) -> Option<ProcessGroup> {
    let master = match master.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let fd = master.as_raw_fd()?;
    // SAFETY: `fd` is the live PTY master descriptor owned by the guard.
    let group = unsafe { libc::tcgetpgrp(fd) };
    descendants::valid(group).then_some(group)
}

#[cfg(not(unix))]
fn foreground_group(_master: &Arc<Mutex<Box<dyn MasterPty + Send>>>) -> Option<ProcessGroup> {
    None
}

#[cfg(unix)]
fn signal_group(root: ProcessGroup, process_group: ProcessGroup, signal: libc::c_int) -> bool {
    if !descendants::owns_group(root, process_group) {
        return false;
    }
    // SAFETY: the shell is spawned with `setsid`, so its pid is its process
    // group id; `killpg` only delivers a signal to that group.
    unsafe { libc::killpg(process_group, signal) == 0 }
}

/// Deliver `SIGHUP` to the shell's process group and to the terminal's
/// foreground process group (when it differs, e.g. an interactive job).
#[cfg(unix)]
fn hangup_group(process_group: Option<ProcessGroup>, foreground: Option<ProcessGroup>) {
    if let Some(group) = process_group {
        let _ = signal_group(group, group, libc::SIGHUP);
        if let Some(foreground) = foreground.filter(|fg| *fg != group) {
            let _ = signal_group(group, foreground, libc::SIGHUP);
        }
    }
}

#[cfg(not(unix))]
fn hangup_group(_process_group: Option<ProcessGroup>, _foreground: Option<ProcessGroup>) {}

/// Force-kill the shell's process group (Unix) — used only after a hangup
/// grace period and when reaping a failed spawn.
#[cfg(unix)]
fn kill_group(process_group: Option<ProcessGroup>) {
    if let Some(group) = process_group {
        let _ = signal_group(group, group, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_group(_process_group: Option<ProcessGroup>) {}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Check the exact workspace key used in the snapshot before accepting a new
/// shell. An absolute child of a newly selected parent workspace is not the
/// same target, even when both paths would pass the ordinary cwd check.
pub(crate) fn checked_terminal_cwd(
    workspace: &Path,
    expected_workspace: &str,
    cwd: Option<&str>,
) -> Result<PathBuf, String> {
    if expected_workspace.is_empty()
        || opencode_core::normalize_path(workspace) != expected_workspace
    {
        return Err(
            "The active project changed. Open a terminal in the current project.".to_owned(),
        );
    }
    resolve_terminal_cwd(workspace, cwd)
}

/// Only identity crosses IPC. Resolve the saved directory on the host and
/// require the same owner and physical directory before releasing output.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TerminalChat {
    pub(crate) session_id: Uuid,
    pub(crate) created_at: i64,
    pub(crate) parent_id: Option<Uuid>,
}

fn terminal_chat(cwd: Option<serde_json::Value>) -> Result<Option<TerminalChat>, String> {
    cwd.map(serde_json::from_value)
        .transpose()
        .map_err(|_| "Choose a chat directory inside the active workspace.".to_owned())
}

/// Open a new terminal in the displayed chat (`cwd` is its owner or null).
///
/// `shell` is optional and backward compatible: omitted/`null`/`"default"`
/// keep the `$SHELL` login shell. Curated ids (`zsh`, `bash`, `sh`; Windows:
/// `pwsh`, `powershell`, `cmd`) are validated server-side and resolved on
/// `PATH`; anything else returns `invalid shell` before a PTY or process is
/// created.
#[tauri::command]
pub async fn terminal_open<R: tauri::Runtime>(
    app: AppHandle<R>,
    cwd: Option<serde_json::Value>,
    cols: u16,
    rows: u16,
    shell: Option<String>,
    expected_workspace: String,
    defer_output: Option<bool>,
) -> Result<TerminalInfo, String> {
    let runtime = app
        .try_state::<Arc<AppRuntime>>()
        .ok_or("Runtime is unavailable.")?;
    let terminals = app
        .try_state::<Arc<TerminalManager>>()
        .ok_or("Terminal is unavailable.")?;
    let chat = terminal_chat(cwd)?;
    runtime
        .with_terminal_directory(&expected_workspace, chat, |target, owner, project| {
            let info = if defer_output == Some(true) {
                terminals.open_deferred(
                    target,
                    cols,
                    rows,
                    shell.as_deref(),
                    owner,
                    Duration::from_secs(15),
                )
            } else {
                terminals.open_with_shell(target, cols, rows, shell.as_deref())
            }?;
            terminals.bind_links(&info.id, project, target);
            Ok(info)
        })
        .await
}

/// Release the reader only after the workbench can route its first event.
#[tauri::command]
pub async fn terminal_attach(
    runtime: State<'_, Arc<AppRuntime>>,
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
    expected_workspace: String,
    cwd: Option<serde_json::Value>,
) -> Result<(), String> {
    let chat = terminal_chat(cwd)?;
    runtime
        .with_terminal_directory(&expected_workspace, chat, |_, owner, _| {
            terminals.attach(&id, owner)
        })
        .await
}

/// List the selectable terminal shells (`default` + curated names) with
/// resolved availability and sanitized labels/paths.
#[tauri::command]
pub async fn list_terminal_shells() -> Result<Vec<TerminalShellInfo>, String> {
    Ok(discover_terminal_shells(&ShellEnvironment::from_process()))
}

/// Send input to a terminal.
#[tauri::command]
pub async fn terminal_write(
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
    data: String,
) -> Result<(), String> {
    let manager = Arc::clone(terminals.inner());
    manager.write(&id, &data)
}

/// Resize a terminal's PTY.
#[tauri::command]
pub async fn terminal_resize(
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let manager = Arc::clone(terminals.inner());
    manager.resize(&id, cols, rows)
}

/// List live terminals in creation order.
#[tauri::command]
pub async fn terminal_list(
    terminals: State<'_, Arc<TerminalManager>>,
) -> Result<Vec<TerminalInfo>, String> {
    let manager = Arc::clone(terminals.inner());
    Ok(manager.list())
}

/// Close one terminal (idempotent: `false` when it already exited).
#[tauri::command]
pub async fn terminal_close(
    terminals: State<'_, Arc<TerminalManager>>,
    id: String,
) -> Result<bool, String> {
    let manager = Arc::clone(terminals.inner());
    Ok(manager.close(&id))
}

/// Close every live terminal (workspace switch / app exit).
#[tauri::command]
pub async fn terminal_close_all(
    terminals: State<'_, Arc<TerminalManager>>,
) -> Result<usize, String> {
    let manager = Arc::clone(terminals.inner());
    Ok(manager.close_all())
}
