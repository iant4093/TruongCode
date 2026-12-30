//! Background shell registry shared by the `bash` tool family and the runner.
//!
//! T81 adds real background shells. The process supervision itself lives in
//! `opencode-tools` (`bash` with `background: true`), because this crate must
//! stay OS-agnostic and cannot depend on `opencode-tools`. What the runner
//! needs is here: a process-global, session-scoped registry of shell state
//! (bounded output tail, exit status, completion notice claim) so tool calls
//! can span turns and a single runner can surface completion notices without
//! touching a frozen [`crate::tool::ToolContext`].
//!
//! # Design
//!
//! * [`BackgroundShells::global`] is a process-global registry keyed by
//!   `session_id`; each [`ShellEntry`] additionally records its
//!   `workspace_root`. A lookup requires **both** the owning session id and
//!   workspace root, so session A can never read session B's shells and a
//!   shell cannot be reached from another workspace.
//! * A single in-memory tail serves the 64 KiB tool window and the local
//!   review window (up to 192 KiB to fit 64K UTF-16 units). Each reader
//!   counts bytes outside its own window as dropped. T90 adds an optional
//!   **full log file** per shell (written by the tools crate under
//!   `<state_root>/opencode-rs/background-shells/<session_uuid>/<shell_id>.log`,
//!   capped at [`BACKGROUND_LOG_CAP_BYTES`]); this registry only records the
//!   path so notices/output can mention it and so eviction/shutdown removes the
//!   file. Readers can ask for a smaller trailing window.
//! * A shell transitions to exactly one [`ShellCompletion`] (`exited`,
//!   `killed`, `timed_out`). The first completion wins. Completion is
//!   broadcast through a `tokio::sync::watch` channel so `bash_wait`,
//!   `bash_kill` and shutdown can await it race-free.
//! * T90: [`BackgroundShells::subscribe_completions`] additionally broadcasts a
//!   [`BackgroundCompletionEvent`] whenever a registered shell records its
//!   terminal completion. The desktop `AppRuntime` subscribes to auto-resume an
//!   idle session; the event is additive and does not change the notice claim
//!   contract (a shell still produces at most one notice, and inline
//!   `bash_wait`/`bash_kill` still suppress it).
//! * A finished shell produces exactly one completion notice. The runner
//!   claims it via [`BackgroundShells::take_pending_notices`]; `bash_wait` and
//!   `bash_kill` claim it inline via [`ShellEntry::claim_notice`] because they
//!   already returned the final result to the model. A notice is delivered at
//!   most once.
//! * Entries are retained after exit (bounded to [`MAX_SHELLS_PER_SESSION`]
//!   per session; finished entries are evicted oldest-first when the session is
//!   full) so `bash_output` can still read the final tail. Evicting an entry
//!   removes its full log file. `Runtime::shutdown` (and desktop session
//!   deletion / workspace switch / app shutdown) kill running shells, remove
//!   entries and delete their session log directories. A hard app crash cannot
//!   run that cleanup, so state-dir log files remain until the next cleanup or
//!   manual removal (documented limit).
//!
//! The process spawn/kill mechanics, bounded output decoding and the
//! `bash_output` / `bash_wait` / `bash_kill` tools live in
//! `crates/tools/src/background.rs`.

#[cfg(windows)]
mod windows_job;
#[cfg(windows)]
pub use windows_job::WindowsJob;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use tokio::sync::{broadcast, watch};
use uuid::Uuid;

use crate::now_millis;
use crate::secret_redaction::Redactor;

/// Maximum raw bytes returned to tools and completion notices.
pub const BACKGROUND_OUTPUT_CAPACITY: usize = 64 * 1024;

/// A UTF-16 unit needs at most three UTF-8 bytes. Keep enough to filter
/// the whole private review window without reading the on-disk log.
const REVIEW_BYTES: usize = 3 * BACKGROUND_OUTPUT_CAPACITY;

/// Bytes of output tail included in a completion notice.
pub const NOTICE_OUTPUT_TAIL_BYTES: usize = 4 * 1024;

/// Maximum raw bytes written to one background shell's full log file (8 MiB).
/// Once reached, [`BACKGROUND_LOG_TRUNCATION_MARKER`] is appended once and
/// further output is not recorded (the in-memory tail still keeps the newest
/// 64 KiB).
pub const BACKGROUND_LOG_CAP_BYTES: usize = 8 * 1024 * 1024;

/// Marker appended once to a full log file when [`BACKGROUND_LOG_CAP_BYTES`]
/// is reached.
pub const BACKGROUND_LOG_TRUNCATION_MARKER: &str =
    "\n... [background shell log truncated at 8 MiB; further output was not recorded] ...\n";

/// Directory (under `<state_root>/opencode-rs/`) that holds per-session full
/// background shell logs.
pub const BACKGROUND_SHELL_LOG_DIR: &str = "background-shells";

/// Debounce shared by the desktop/TUI auto-resume schedulers: shell
/// completions observed within this window are delivered by one resume turn,
/// oldest-first, instead of one turn per shell.
pub const BACKGROUND_RESUME_DEBOUNCE: Duration = Duration::from_millis(150);

/// Capacity of the completion-event broadcast channel.
pub const COMPLETION_EVENT_CAPACITY: usize = 256;

/// Maximum number of shell entries retained per session (running + finished).
///
/// When a session is full, the oldest finished entries are evicted to make
/// room; if every retained shell is still running the spawn is refused with
/// [`ShellRegistryError::TooManyRunning`].
pub const MAX_SHELLS_PER_SESSION: usize = 32;

/// How long `Runtime::shutdown` waits for killed shells to reap before it
/// stops waiting and clears the workspace's registry entries.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(6);

/// Prefix of every generated background shell id.
pub const SHELL_ID_PREFIX: &str = "sh_";

/// Length in hex characters after [`SHELL_ID_PREFIX`].
const SHELL_ID_HEX_LEN: usize = 8;

/// Guidance appended to the main system prompt (and general subagent prompt)
/// so the model knows how to use background shells without polling.
pub const BACKGROUND_SHELLS_PROMPT: &str = "\
## Background shells

`bash` accepts `background: true` to start a long-running command (a dev server, watcher, or slow build) without blocking the turn. It returns immediately with a shell id and PID. A background command has **no timeout by default**; pass `timeout_ms` to stop it automatically and use `bash_kill { \"shell_id\": \"sh_…\" }` to stop it yourself. Background output is kept in a bounded in-memory tail (the last 64 KiB) and the full output is also written to a local log file (capped at 8 MiB) whose path is returned as `Full log: <path>`; older tail bytes are discarded from the model-visible tail, while the log keeps the earlier output until the cap.

Use `bash_output { \"shell_id\": \"sh_…\" }` to read the current output tail while it runs, and `bash_wait { \"shell_id\": \"sh_…\" }` to block until it exits (or its timeout elapses). Do not poll with `bash_output` or sleep in a loop: when a background shell exits you receive a `<background-result shell_id=\"…\" status=\"…\" exit_code=\"…\">` message in the conversation automatically. `bash_wait` / `bash_kill` return the final result inline and suppress that notice. A subagent must collect its results before the worker returns. Worker cleanup stops any remaining commands. Start requested services in the primary chat. In the desktop app, a shell that finishes while its primary session is idle can resume that session so you can react to the notice; keep working on anything that does not depend on the result, and only start a long-running server when the user asked for one.";

/// Lifecycle state of one background shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShellStatus {
    /// The shell is still running.
    Running,
    /// The command exited on its own (exit code or terminating signal known
    /// from the OS wait status).
    Exited,
    /// A `bash_kill` request terminated the process group.
    Killed,
    /// The optional background `timeout_ms` elapsed and the process group was
    /// terminated.
    TimedOut,
}

impl ShellStatus {
    /// Lowercase wire/diagnostic name (`running`, `exited`, `killed`,
    /// `timed_out`).
    pub fn as_str(self) -> &'static str {
        match self {
            ShellStatus::Running => "running",
            ShellStatus::Exited => "exited",
            ShellStatus::Killed => "killed",
            ShellStatus::TimedOut => "timed_out",
        }
    }

    /// Whether the shell has not finished yet.
    pub fn is_running(self) -> bool {
        matches!(self, ShellStatus::Running)
    }

    /// Whether the shell has a terminal state.
    pub fn is_finished(self) -> bool {
        !self.is_running()
    }
}

/// Why a running shell was asked to terminate. The first request wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillReason {
    /// Explicit `bash_kill` (or shutdown / session deletion).
    Killed,
    /// The optional background `timeout_ms` elapsed.
    TimedOut,
}

/// Terminal state of one background shell. `status` is never
/// [`ShellStatus::Running`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellCompletion {
    /// Terminal status (`exited`, `killed` or `timed_out`).
    pub status: ShellStatus,
    /// Exit code reported by the OS wait status, when the child exited
    /// normally.
    pub exit_code: Option<i32>,
    /// Terminating signal, when the child was killed by a signal.
    pub signal: Option<i32>,
    /// Unix epoch milliseconds when the completion was recorded.
    pub completed_at: i64,
}

/// One trailing window of a shell's captured output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellOutput {
    /// Raw captured bytes for the requested trailing window (oldest first).
    pub bytes: Vec<u8>,
    /// Number of bytes returned in `bytes`.
    pub returned_bytes: usize,
    /// Bytes available to this reader before its requested limit.
    pub retained_bytes: usize,
    /// Total bytes appended over the shell's lifetime.
    pub total_bytes: u64,
    /// Bytes dropped from the front of the ring (or excluded by the requested
    /// window).
    pub dropped_bytes: u64,
    /// `true` when some output is not included in `bytes`.
    pub truncated: bool,
}

#[derive(Debug, Default)]
struct OutputTail {
    bytes: VecDeque<u8>,
    total_bytes: u64,
}

impl OutputTail {
    fn append(&mut self, chunk: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(chunk.len() as u64);
        let newest = &chunk[chunk.len().saturating_sub(REVIEW_BYTES)..];
        let size = self.bytes.len() + newest.len();
        // Evict before appending, including a single over-capacity chunk.
        // A deque avoids shifting the entire review tail on tiny writes.
        self.bytes.drain(..size.saturating_sub(REVIEW_BYTES));
        if self.bytes.capacity() < size.min(REVIEW_BYTES) {
            let desired = size.max(self.bytes.capacity() * 2).min(REVIEW_BYTES);
            self.bytes.reserve_exact(desired - self.bytes.len());
        }
        self.bytes.extend(newest);
    }

    fn window(&self, max_bytes: usize, capacity: usize) -> ShellOutput {
        let retained_bytes = self.bytes.len().min(capacity);
        let returned_bytes = max_bytes.min(retained_bytes);
        let start = self.bytes.len() - returned_bytes;
        let dropped_bytes = self.total_bytes.saturating_sub(returned_bytes as u64);
        ShellOutput {
            bytes: self.bytes.range(start..).copied().collect(),
            returned_bytes,
            retained_bytes,
            total_bytes: self.total_bytes,
            dropped_bytes,
            truncated: dropped_bytes > 0,
        }
    }
}

/// T90: completion broadcast emitted when a registered shell records its
/// terminal state. Subscribers (the desktop `AppRuntime`, the TUI host) use it
/// to schedule an auto-resume turn for an idle session; the completion notice
/// itself still flows through [`BackgroundShells::take_pending_notices`], so a
/// subscriber must never assume the notice is unclaimed (inline `bash_wait` /
/// `bash_kill` or a running turn's step boundary may claim it first).
///
/// The event carries no output; consumers read the bounded tail from the
/// registry/notice at resume time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundCompletionEvent {
    /// Session that owns the shell.
    pub session_id: Uuid,
    /// Canonical workspace root the shell was started in.
    pub workspace_root: PathBuf,
    /// Shell id (`sh_…`).
    pub shell_id: String,
    /// Terminal completion record.
    pub completion: ShellCompletion,
}

impl BackgroundCompletionEvent {
    /// Terminal status (`exited`, `killed` or `timed_out`).
    pub fn status(&self) -> ShellStatus {
        self.completion.status
    }

    /// Exit code when the child exited normally.
    pub fn exit_code(&self) -> Option<i32> {
        self.completion.exit_code
    }
}

/// `<state_root>/opencode-rs/background-shells`: root directory for the full
/// per-shell log files under an explicit state root.
///
/// The runtime resolves the process state root (`XDG_STATE_HOME` or
/// `$HOME/.local/state`) and passes this directory to the `bash` tool so tests
/// and embedders inject a private temp root instead of the ambient environment.
pub fn background_log_root(state_root: &Path) -> PathBuf {
    state_root
        .join("opencode-rs")
        .join(BACKGROUND_SHELL_LOG_DIR)
}

/// Directory holding the full logs for one session:
/// `<log_root>/<session_uuid>`. `session_uuid` is a [`Uuid`], so the path can
/// never escape the log root.
pub fn session_log_dir(log_root: &Path, session_id: Uuid) -> PathBuf {
    log_root.join(session_id.to_string())
}

/// Path of one shell's full log: `<log_root>/<session_uuid>/<shell_id>.log`.
///
/// Returns `None` when `shell_id` is malformed (`sh_` + 8 lowercase hex); the
/// path is only ever built from a generated, validated id.
pub fn shell_log_path(log_root: &Path, session_id: Uuid, shell_id: &str) -> Option<PathBuf> {
    if !is_valid_shell_id(shell_id) {
        return None;
    }
    Some(session_log_dir(log_root, session_id).join(format!("{shell_id}.log")))
}

/// Closing an evicted entry is terminal, even when its supervisor is late.
#[derive(Debug)]
enum RetainedLog {
    Pending,
    Ready { file: File, digest: [u8; 32] },
    Closed,
}

/// Shared state of one background shell.
///
/// Created by the `bash` tool after spawning the child; the supervisor task in
/// `opencode-tools` appends output, records the completion and performs
/// termination. The registry never spawns or signals processes itself.
#[derive(Debug)]
pub struct ShellEntry {
    id: String,
    // Set only on launches from an actual tool context. Neither a session
    // ID nor a matching creation time proves a shell belongs to this turn.
    origin: Option<Uuid>,
    // Only the launcher can supply the real supervisor's monotonic deadline.
    // Services without a watchdog do not hold a worker report open.
    deadline: OnceLock<tokio::time::Instant>,
    session_id: Uuid,
    workspace_root: PathBuf,
    // Launch location for local removal protection. The workspace remains
    // the lookup and permission boundary, including after a handoff.
    workdir: PathBuf,
    command: String,
    pid: Option<u32>,
    started_at: i64,
    output: Mutex<OutputTail>,
    completion: watch::Sender<Option<ShellCompletion>>,
    output_events: watch::Sender<u64>,
    kill: watch::Sender<Option<KillReason>>,
    notice_claimed: AtomicBool,
    notification_id: Uuid,
    /// T90: path of the optional full log file (set once by the tool after the
    /// file exists). `None` when no log root was configured or creation failed.
    log_path: OnceLock<PathBuf>,
    /// The original private log handle and its writer's content digest.
    /// Never reopen the display path to serve a page of shell output.
    retained_log: Mutex<RetainedLog>,
    /// T90: completion-event sink installed by the registry at registration.
    completion_events: Mutex<Option<broadcast::Sender<BackgroundCompletionEvent>>>,
    /// T107: redactor over the env-secret values injected into this shell at
    /// spawn. It is a snapshot for the lifetime of the shell (a later rotation
    /// or removal of a secret never un-redacts output this shell already
    /// produced). `None`/empty when the shell was started without secrets.
    redaction: Mutex<Option<Redactor>>,
}

impl ShellEntry {
    /// Allocate a fresh shell entry with a unique `sh_<8 hex>` id, a fresh
    /// notification message id and current timestamps.
    ///
    /// `pid` is the OS process id of the spawned shell leader when available.
    pub fn new(
        session_id: Uuid,
        workspace_root: impl Into<PathBuf>,
        command: impl Into<String>,
        pid: Option<u32>,
    ) -> Self {
        let (completion, _) = watch::channel(None);
        let (output_events, _) = watch::channel(0);
        let (kill, _) = watch::channel(None);
        let workspace_root = workspace_root.into();
        Self {
            id: new_shell_id(),
            origin: None,
            deadline: OnceLock::new(),
            session_id,
            workdir: directory_key(&workspace_root),
            workspace_root,
            command: command.into(),
            pid,
            started_at: now_millis(),
            output: Mutex::new(OutputTail::default()),
            completion,
            output_events,
            kill,
            notice_claimed: AtomicBool::new(false),
            notification_id: Uuid::new_v4(),
            log_path: OnceLock::new(),
            retained_log: Mutex::new(RetainedLog::Pending),
            completion_events: Mutex::new(None),
            redaction: Mutex::new(None),
        }
    }

    /// Stable shell id (`sh_` followed by 8 lowercase hex characters).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Session that owns this shell.
    pub fn session_id(&self) -> Uuid {
        self.session_id
    }

    /// Canonical workspace root the command runs in.
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Record the approved launch directory for worktree protection without
    /// changing session ownership or exposing it in shell events.
    pub fn with_workdir(mut self, path: &Path) -> Self {
        self.workdir = directory_key(path);
        self
    }

    /// Original command string.
    pub fn command(&self) -> &str {
        &self.command
    }

    /// Associate the supervised launch with the assistant step that called it.
    #[must_use]
    pub fn with_origin(mut self, message_id: Uuid) -> Self {
        self.origin = Some(message_id);
        self
    }

    pub(crate) fn origin(&self) -> Option<Uuid> {
        self.origin
    }

    /// Record the actual supervisor timeout once. A foreground handoff may
    /// have already spent part of it. This does not start or reset a timer.
    pub fn set_deadline(&self, deadline: tokio::time::Instant) {
        let _ = self.deadline.set(deadline);
    }

    /// Existing watchdog deadline, if this is a time-limited job.
    pub fn deadline(&self) -> Option<tokio::time::Instant> {
        self.deadline.get().copied()
    }

    /// OS process id of the shell leader, when known.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Unix epoch milliseconds when the shell was spawned.
    pub fn started_at(&self) -> i64 {
        self.started_at
    }

    /// Id of the synthetic user message that carries this shell's completion
    /// notice. Stable for the shell's lifetime so a notice can never be
    /// persisted twice.
    pub fn notification_id(&self) -> Uuid {
        self.notification_id
    }

    /// Record the full log file path for this shell (first call wins). Called
    /// by the `bash` tool after creating the private log file.
    pub fn set_log_path(&self, path: PathBuf) {
        let _ = self.log_path.set(path);
    }

    /// Path of the shell's full log file, when one was created. Kept after the
    /// shell exits so `bash_output` / notices can point at it; removed when the
    /// entry is evicted or its session/workspace/registry is shut down.
    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.get().map(PathBuf::as_path)
    }

    /// Transfer ownership of the original file from the shell supervisor
    /// after its readers have finished, before publishing shell completion.
    pub fn retain_completed_log(&self, file: File, digest: [u8; 32]) {
        let mut slot = self.retained_log.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(*slot, RetainedLog::Pending) && self.status().is_running() {
            *slot = RetainedLog::Ready { file, digest };
        }
    }

    /// Read a bounded snapshot from the original file handle. The caller
    /// must verify the returned writer digest before displaying any bytes.
    /// Blocking I/O, only available after shell completion.
    pub fn read_retained_log(&self) -> io::Result<Option<(Vec<u8>, [u8; 32])>> {
        if self.status().is_running() {
            return Ok(None);
        }
        let mut slot = self.retained_log.lock().unwrap_or_else(|p| p.into_inner());
        let RetainedLog::Ready { file, digest } = &mut *slot else {
            return Ok(None);
        };
        let cap = BACKGROUND_LOG_CAP_BYTES + BACKGROUND_LOG_TRUNCATION_MARKER.len();
        file.rewind()?;
        let mut bytes = Vec::new();
        file.take((cap + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > cap {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "background log exceeds its retention limit",
            ));
        }
        Ok(Some((bytes, *digest)))
    }

    /// T107: install the redactor for the env-secret values injected into this
    /// shell at spawn. Called once by the `bash` tool before supervision
    /// starts; the latest call wins. With no values (or only values shorter
    /// than the redaction threshold) the redactor is inactive and every
    /// redaction helper is an identity.
    pub fn set_redaction_values(&self, values: Vec<String>) {
        self.set_redactor(Redactor::new(values));
    }

    /// T107: install a prebuilt redactor (the `bash` tool builds one over the
    /// resolved env-secret values and reuses it for the full log and notice).
    pub fn set_redactor(&self, redactor: Redactor) {
        match self.redaction.lock() {
            Ok(mut slot) => *slot = Some(redactor),
            Err(poisoned) => *poisoned.into_inner() = Some(redactor),
        }
    }

    /// Whether any injected secret value is eligible for redaction in this
    /// shell's output (used by the tools to label the full log as redacted).
    pub fn redaction_active(&self) -> bool {
        match self.redaction.lock() {
            Ok(slot) => slot.as_ref().is_some_and(Redactor::is_active),
            Err(poisoned) => poisoned
                .into_inner()
                .as_ref()
                .is_some_and(Redactor::is_active),
        }
    }

    /// T107: redact configured env-secret values from `text` (model-facing
    /// shell output, tails and completion notices). A snapshot of the redactor
    /// is cloned under the lock so matching never holds the mutex.
    pub fn redact_text(&self, text: &str) -> String {
        let redactor = match self.redaction.lock() {
            Ok(slot) => slot.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        match redactor {
            Some(redactor) => redactor.redact(text),
            None => text.to_owned(),
        }
    }

    /// Clone the shell's redactor snapshot, if one was installed.
    pub fn redactor(&self) -> Option<Redactor> {
        match self.redaction.lock() {
            Ok(slot) => slot.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Install the registry's completion-event sender (registration only; a
    /// shell finished before registration never replays an event).
    fn set_completion_sink(&self, sink: broadcast::Sender<BackgroundCompletionEvent>) {
        match self.completion_events.lock() {
            Ok(mut slot) => *slot = Some(sink),
            Err(poisoned) => *poisoned.into_inner() = Some(sink),
        }
    }

    fn lock_output(&self) -> MutexGuard<'_, OutputTail> {
        self.output
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Append captured output bytes to the bounded tail ring and wake
    /// `bash_output { wait_ms }` waiters.
    pub fn append_output(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let total = {
            let mut output = self.lock_output();
            output.append(bytes);
            output.total_bytes
        };
        self.output_events.send_replace(total);
    }

    /// Total bytes ever appended (also the value watched for new output).
    pub fn total_output_bytes(&self) -> u64 {
        self.lock_output().total_bytes
    }

    /// Return the trailing `max_bytes` of captured output (clamped to the
    /// tool window size).
    pub fn output(&self, max_bytes: usize) -> ShellOutput {
        self.lock_output()
            .window(max_bytes, BACKGROUND_OUTPUT_CAPACITY)
    }

    /// Raw, bounded tail for a local viewer after checking shell access.
    /// Filter the complete window before clipping or displaying any text.
    /// Tools and model-bound notices must continue to use [`Self::output`].
    pub fn review_output(&self) -> ShellOutput {
        self.lock_output().window(REVIEW_BYTES, REVIEW_BYTES)
    }

    /// Subscribe to output-growth events (the value is the new total byte
    /// count).
    pub fn subscribe_output(&self) -> watch::Receiver<u64> {
        self.output_events.subscribe()
    }

    /// Current terminal status, or [`ShellStatus::Running`].
    pub fn status(&self) -> ShellStatus {
        self.completion()
            .map(|completion| completion.status)
            .unwrap_or(ShellStatus::Running)
    }

    /// Completion record, if the shell has finished.
    pub fn completion(&self) -> Option<ShellCompletion> {
        *self.completion.borrow()
    }

    /// Subscribe to completion changes. The initial value is `None` while the
    /// shell is running.
    pub fn subscribe_completion(&self) -> watch::Receiver<Option<ShellCompletion>> {
        self.completion.subscribe()
    }

    /// Wait until the shell finishes and return its completion.
    ///
    /// Race-free: a completion recorded before the subscription is still
    /// observed on the first check.
    pub async fn wait_for_completion(&self) -> ShellCompletion {
        let mut receiver = self.completion.subscribe();
        loop {
            if let Some(completion) = *receiver.borrow_and_update() {
                return completion;
            }
            if receiver.changed().await.is_err() {
                // The sender lives in `self`, so this can only happen if the
                // watch channel was closed; fall back to the current value.
                break;
            }
        }
        self.completion().unwrap_or(ShellCompletion {
            status: ShellStatus::Killed,
            exit_code: None,
            signal: None,
            completed_at: now_millis(),
        })
    }

    /// Record the first terminal completion. Later calls are ignored, so the
    /// supervisor's exit classification cannot be overwritten by a kill
    /// request racing the exit.
    pub fn finish(&self, mut completion: ShellCompletion) {
        if completion.status.is_running() {
            // A terminal completion must never claim to be still running.
            completion.status = ShellStatus::Exited;
        }
        let recorded = self.completion.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(completion);
                true
            } else {
                false
            }
        });
        if recorded {
            let event = BackgroundCompletionEvent {
                session_id: self.session_id,
                workspace_root: self.workspace_root.clone(),
                shell_id: self.id.clone(),
                completion,
            };
            let sender = match self.completion_events.lock() {
                Ok(slot) => slot.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            };
            if let Some(sender) = sender {
                // No subscribers is fine: the notice pipeline is independent.
                let _ = sender.send(event);
            }
        }
    }

    /// Ask the supervisor to terminate the shell. The first reason wins;
    /// returns `true` when this call recorded the request.
    pub fn request_kill(&self, reason: KillReason) -> bool {
        if self.completion().is_some() {
            return false;
        }
        self.kill.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(reason);
                true
            } else {
                false
            }
        })
    }

    /// The recorded kill reason, if a kill was requested.
    pub fn kill_reason(&self) -> Option<KillReason> {
        *self.kill.borrow()
    }

    /// Subscribe to kill requests. The supervisor creates its receiver before
    /// checking the current value so a request made before the task starts is
    /// never missed.
    pub fn subscribe_kill(&self) -> watch::Receiver<Option<KillReason>> {
        self.kill.subscribe()
    }

    /// Claim this shell's completion notice. Returns `true` for the first
    /// caller only; the runner, `bash_wait` and `bash_kill` all go through this
    /// so a finished shell is announced at most once.
    pub fn claim_notice(&self) -> bool {
        self.notice_claimed
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// Claim one finished shell for inline delivery or an automatic notice.
    /// A mixed wait must never drain all the other notices in this session.
    pub(crate) fn take_notice(&self) -> Option<BackgroundNotice> {
        let completion = self.completion()?;
        if !self.claim_notice() {
            return None;
        }

        // A secret can cross the notice cutoff. Scrub the retained ring before
        // clipping in that case, while still reporting the raw byte budget.
        let redactor = self.redactor().filter(Redactor::is_active);
        let output = self.output(if redactor.is_some() {
            BACKGROUND_OUTPUT_CAPACITY
        } else {
            NOTICE_OUTPUT_TAIL_BYTES
        });
        let mut output_tail = decode_for_notice(&output.bytes);
        if let Some(redactor) = redactor {
            output_tail = redactor.redact(&output_tail);
        }
        let start = output_tail
            .ceil_char_boundary(output_tail.len().saturating_sub(NOTICE_OUTPUT_TAIL_BYTES));
        output_tail.drain(..start);
        Some(BackgroundNotice {
            shell_id: self.id().to_owned(),
            notification_id: self.notification_id(),
            session_id: self.session_id(),
            command: self.redact_text(self.command()),
            status: completion.status,
            exit_code: completion.exit_code,
            signal: completion.signal,
            started_at: self.started_at(),
            completed_at: completion.completed_at,
            duration_ms: duration_ms(self.started_at(), completion.completed_at),
            output_tail,
            output_tail_bytes: output.returned_bytes.min(NOTICE_OUTPUT_TAIL_BYTES),
            total_output_bytes: output.total_bytes,
            truncated: output.truncated
                || output.returned_bytes > NOTICE_OUTPUT_TAIL_BYTES
                || start > 0,
            log_path: self.log_path().map(crate::normalize_path),
        })
    }

    /// Whether the completion notice has already been claimed.
    pub fn notice_claimed(&self) -> bool {
        self.notice_claimed.load(Ordering::SeqCst)
    }
}

/// One completion notice ready to be persisted as a synthetic user message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundNotice {
    /// Shell id the notice refers to.
    pub shell_id: String,
    /// Message id to use for the persisted synthetic user message.
    pub notification_id: Uuid,
    /// Owning session.
    pub session_id: Uuid,
    /// Original command string.
    pub command: String,
    /// Terminal status (`exited`, `killed` or `timed_out`).
    pub status: ShellStatus,
    /// Exit code when the child exited normally.
    pub exit_code: Option<i32>,
    /// Terminating signal when the child was killed by a signal.
    pub signal: Option<i32>,
    /// Unix epoch milliseconds when the shell was spawned.
    pub started_at: i64,
    /// Unix epoch milliseconds when the shell finished.
    pub completed_at: i64,
    /// Wall-clock duration in milliseconds.
    pub duration_ms: u64,
    /// Decoded tail of the bounded output buffer (at most
    /// [`NOTICE_OUTPUT_TAIL_BYTES`] bytes of raw output).
    pub output_tail: String,
    /// Bytes of raw output returned in `output_tail`.
    pub output_tail_bytes: usize,
    /// Total bytes of output captured over the shell's lifetime.
    pub total_output_bytes: u64,
    /// `true` when not all output is included in `output_tail`.
    pub truncated: bool,
    /// T90: normalized path of the full log file, when one was created. Local
    /// state-dir path (never user-workspace content); included so the model can
    /// point the user at the full output when the bounded tail is not enough.
    pub log_path: Option<String>,
}

impl BackgroundNotice {
    /// Render the synthetic user message sent to the model.
    ///
    /// The body is wrapped in `<background-result shell_id="…" status="…"
    /// exit_code="…">…</background-result>` and includes the (bounded) output
    /// tail, so the model can react without another tool call.
    pub fn render(&self) -> String {
        let mut rendered = String::new();
        let mut open = format!(
            "<background-result shell_id=\"{}\" status=\"{}\"",
            self.shell_id,
            self.status.as_str()
        );
        if let Some(exit_code) = self.exit_code {
            open.push_str(&format!(" exit_code=\"{exit_code}\""));
        }
        if let Some(signal) = self.signal {
            open.push_str(&format!(" signal=\"{signal}\""));
        }
        open.push('>');
        rendered.push_str(&open);
        rendered.push('\n');

        let duration = format_duration_ms(self.duration_ms);
        match self.status {
            ShellStatus::Exited => match (self.exit_code, self.signal) {
                (Some(code), _) => rendered.push_str(&format!(
                    "Background shell {} finished with exit code {code} after {duration}.\n",
                    self.shell_id
                )),
                (None, Some(signal)) => rendered.push_str(&format!(
                    "Background shell {} ended after {duration} (terminated by signal {signal}).\n",
                    self.shell_id
                )),
                (None, None) => rendered.push_str(&format!(
                    "Background shell {} finished after {duration}.\n",
                    self.shell_id
                )),
            },
            ShellStatus::Killed => rendered.push_str(&format!(
                "Background shell {} was killed after {duration}.\n",
                self.shell_id
            )),
            ShellStatus::TimedOut => rendered.push_str(&format!(
                "Background shell {} was stopped by its background timeout after {duration}.\n",
                self.shell_id
            )),
            ShellStatus::Running => rendered.push_str(&format!(
                "Background shell {} is still running after {duration}.\n",
                self.shell_id
            )),
        }

        rendered.push_str(&format!(
            "Command: {}\n",
            command_preview(&self.command, 200)
        ));
        if let Some(log_path) = &self.log_path {
            rendered.push_str(&format!("Full log: {log_path}\n"));
        }

        let trimmed_tail = self.output_tail.trim_end_matches('\n');
        if trimmed_tail.trim().is_empty() {
            rendered.push_str("Output tail: (no output)\n");
        } else if self.truncated {
            rendered.push_str(&format!(
                "Output tail (last {} of {} bytes; use bash_output to read more):\n{}\n",
                self.output_tail_bytes, self.total_output_bytes, trimmed_tail
            ));
        } else {
            rendered.push_str(&format!(
                "Output tail ({} bytes):\n{}\n",
                self.output_tail_bytes, trimmed_tail
            ));
        }
        rendered.push_str(
            "Use bash_output with this shell id to read the current output tail; bash_wait returns the final result inline and suppresses this notice.\n",
        );
        rendered.push_str("</background-result>");
        rendered
    }
}

/// Error returned when a shell cannot be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShellRegistryError {
    /// The per-session cap is reached and every retained shell is running.
    #[error("too many running background shells for this session (max {limit}); kill one with bash_kill before starting another")]
    TooManyRunning {
        /// Per-session cap ([`MAX_SHELLS_PER_SESSION`]).
        limit: usize,
    },
    /// The generated id collided with an existing entry in the session.
    #[error("background shell id `{0}` is already registered")]
    DuplicateId(String),
    /// A user requested removal of the directory before shell registration.
    #[error("A worktree is being removed. Wait for it to finish before running a command.")]
    WorktreeBusy,
}

/// Shorthand for [`BackgroundShells::global`] (the process-global registry).
pub fn global() -> &'static BackgroundShells {
    BackgroundShells::global()
}

// Keep claims local to the existing registry. The owner keeps the strong
// reference through startup, failure, cancellation and any child reaping.
// Weak references cannot strand a checkout when an IPC future is dropped.
#[derive(Debug, Default)]
struct DirectoryClaims {
    active: Vec<Weak<PathBuf>>,
    removals: Vec<Weak<PathBuf>>,
}

fn directory_key(path: &Path) -> PathBuf {
    // A new or stale worktree can have missing parents. Apply the nearest
    // existing ancestor's canonical spelling to the remaining components,
    // including macOS temporary-directory aliases and Windows drive prefixes.
    for prefix in path.ancestors() {
        if let Ok(base) = prefix.canonicalize() {
            if prefix == path {
                return base;
            }
            if let Ok(tail) = path.strip_prefix(prefix) {
                return crate::path_util::normalize_lexical(&base.join(tail));
            }
        }
    }
    crate::path_util::normalize_lexical(path)
}

impl DirectoryClaims {
    fn prune(&mut self) {
        self.active.retain(|entry| entry.strong_count() > 0);
        self.removals.retain(|entry| entry.strong_count() > 0);
    }
}

/// Process-global, session-scoped background shell registry.
#[derive(Debug)]
pub struct BackgroundShells {
    inner: Mutex<HashMap<Uuid, Vec<Arc<ShellEntry>>>>,
    directories: Mutex<DirectoryClaims>,
    /// T90: completion broadcast. Cloned into each registered entry so a
    /// terminal transition reaches subscribers without the registry polling.
    completions: broadcast::Sender<BackgroundCompletionEvent>,
}

impl Default for BackgroundShells {
    fn default() -> Self {
        Self::new()
    }
}

impl BackgroundShells {
    /// The process-global registry used by the built-in tools and the runner.
    pub fn global() -> &'static BackgroundShells {
        static GLOBAL: OnceLock<BackgroundShells> = OnceLock::new();
        GLOBAL.get_or_init(BackgroundShells::default)
    }

    /// A fresh, isolated registry (used by unit tests that must not share
    /// state with the global one).
    pub fn new() -> Self {
        let (completions, _) = broadcast::channel(COMPLETION_EVENT_CAPACITY.max(1));
        Self {
            inner: Mutex::new(HashMap::new()),
            directories: Mutex::new(DirectoryClaims::default()),
            completions,
        }
    }

    /// T90: subscribe to terminal completion events for shells registered in
    /// this registry from now on.
    ///
    /// Subscribe **before** spawning the shells whose completions matter: only
    /// transitions recorded by a registered shell are broadcast, and a shell
    /// that already finished does not replay an event when it is registered.
    /// The channel is a lossy broadcast ring (a slow subscriber sees `Lagged`
    /// and can recover pending notices from [`Self::take_pending_notices`]);
    /// completion events never carry output and never claim the notice.
    pub fn subscribe_completions(&self) -> broadcast::Receiver<BackgroundCompletionEvent> {
        self.completions.subscribe()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Vec<Arc<ShellEntry>>>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Keep a pending or active local job's directory alive until the
    /// returned claim is dropped. A checkout being removed cannot gain a
    /// new user underneath it, even before a shell has a process id.
    #[must_use]
    pub fn claim_workdir(&self, path: &Path) -> Option<Arc<PathBuf>> {
        let path = Arc::new(directory_key(path));
        let mut claims = self.directories.lock().unwrap_or_else(|e| e.into_inner());
        claims.prune();
        if claims
            .removals
            .iter()
            .filter_map(Weak::upgrade)
            .any(|root| path.starts_with(root.as_path()))
        {
            return None;
        }
        claims.active.push(Arc::downgrade(&path));
        Some(path)
    }

    /// Reserve a checkout and its descendants against new jobs. The same
    /// mutex protects acquisition on both sides. Registered background
    /// shells outlive the launching task, so check their live status too.
    #[must_use]
    pub fn reserve_worktree_removal(&self, root: &Path) -> Option<Arc<PathBuf>> {
        let root = Arc::new(directory_key(root));
        let mut claims = self.directories.lock().unwrap_or_else(|e| e.into_inner());
        claims.prune();
        if claims
            .removals
            .iter()
            .filter_map(Weak::upgrade)
            .any(|other| other.starts_with(root.as_path()) || root.starts_with(other.as_path()))
            || claims
                .active
                .iter()
                .filter_map(Weak::upgrade)
                .any(|path| path.starts_with(root.as_path()))
            || self.lock().values().flatten().any(|entry| {
                entry.status().is_running() && entry.workdir.starts_with(root.as_path())
            })
        {
            return None;
        }
        claims.removals.push(Arc::downgrade(&root));
        Some(root)
    }

    /// Make room for one more shell in `session_id`, evicting the oldest
    /// finished entries when the session is at [`MAX_SHELLS_PER_SESSION`].
    /// T90: an evicted entry's full log file (and its now-empty session log
    /// directory) is removed.
    pub fn ensure_capacity(&self, session_id: Uuid) -> Result<(), ShellRegistryError> {
        let mut evicted: Vec<Arc<ShellEntry>> = Vec::new();
        let result = {
            let mut inner = self.lock();
            let entries = inner.entry(session_id).or_default();
            loop {
                if entries.len() < MAX_SHELLS_PER_SESSION {
                    break Ok(());
                }
                match entries
                    .iter()
                    .position(|entry| entry.status().is_finished())
                {
                    Some(index) => evicted.push(entries.remove(index)),
                    None => {
                        break Err(ShellRegistryError::TooManyRunning {
                            limit: MAX_SHELLS_PER_SESSION,
                        })
                    }
                }
            }
        };
        remove_entry_logs(&evicted);
        result
    }

    /// Register a newly spawned shell. Evicts the oldest finished entries of
    /// the same session when needed (T90: removing the evicted entries' log
    /// files). Installs the completion-event sink so later terminal transitions
    /// are broadcast to [`Self::subscribe_completions`] subscribers.
    pub fn register(&self, entry: Arc<ShellEntry>) -> Result<(), ShellRegistryError> {
        let _registration = self
            .claim_workdir(&entry.workdir)
            .ok_or(ShellRegistryError::WorktreeBusy)?;
        let session_id = entry.session_id;
        entry.set_completion_sink(self.completions.clone());
        let mut evicted: Vec<Arc<ShellEntry>> = Vec::new();
        let result = {
            let mut inner = self.lock();
            let entries = inner.entry(session_id).or_default();
            if entries.iter().any(|existing| existing.id() == entry.id()) {
                Err(ShellRegistryError::DuplicateId(entry.id().to_owned()))
            } else {
                let mut outcome = Ok(());
                while entries.len() >= MAX_SHELLS_PER_SESSION {
                    match entries
                        .iter()
                        .position(|existing| existing.status().is_finished())
                    {
                        Some(index) => evicted.push(entries.remove(index)),
                        None => {
                            outcome = Err(ShellRegistryError::TooManyRunning {
                                limit: MAX_SHELLS_PER_SESSION,
                            });
                            break;
                        }
                    }
                }
                if outcome.is_ok() {
                    entries.push(entry);
                }
                outcome
            }
        };
        remove_entry_logs(&evicted);
        result
    }

    /// Look up a shell by id, restricted to its owning session and workspace.
    pub fn find(
        &self,
        session_id: Uuid,
        workspace_root: &Path,
        shell_id: &str,
    ) -> Option<Arc<ShellEntry>> {
        let inner = self.lock();
        inner.get(&session_id).and_then(|entries| {
            entries
                .iter()
                .find(|entry| entry.id() == shell_id && entry.workspace_root() == workspace_root)
                .cloned()
        })
    }

    /// All entries owned by `session_id`, in spawn order.
    pub fn list(&self, session_id: Uuid) -> Vec<Arc<ShellEntry>> {
        self.lock().get(&session_id).cloned().unwrap_or_default()
    }

    /// Active jobs across this process. A desktop quit review can compare
    /// opaque identities without exposing commands, paths or session text.
    /// Reading this snapshot never claims completion notices.
    pub fn running_notification_ids(&self) -> Vec<Uuid> {
        self.lock()
            .values()
            .flatten()
            .filter(|entry| entry.status().is_running())
            .map(|entry| entry.notification_id())
            .collect()
    }

    /// Number of entries (running + finished) currently registered for a
    /// session.
    pub fn len(&self, session_id: Uuid) -> usize {
        self.lock().get(&session_id).map_or(0, Vec::len)
    }

    /// Whether the session has no registered shells.
    pub fn is_empty(&self, session_id: Uuid) -> bool {
        self.len(session_id) == 0
    }

    /// Claim and return every finished shell's completion notice for
    /// `session_id`, oldest completion first. Each notice is claimed at most
    /// once; a shell still running never produces one.
    pub fn take_pending_notices(&self, session_id: Uuid) -> Vec<BackgroundNotice> {
        self.take_matching_notices(session_id, |_| true)
    }

    pub(crate) fn take_matching_notices(
        &self,
        session_id: Uuid,
        owns: impl Fn(&ShellEntry) -> bool,
    ) -> Vec<BackgroundNotice> {
        let mut notices: Vec<_> = self
            .list(session_id)
            .iter()
            .filter(|entry| owns(entry))
            .filter_map(|entry| entry.take_notice())
            .collect();
        notices.sort_by(|left, right| {
            left.completed_at
                .cmp(&right.completed_at)
                .then_with(|| left.started_at.cmp(&right.started_at))
                .then_with(|| left.shell_id.cmp(&right.shell_id))
        });
        notices
    }

    /// Number of finished shells whose notice has not been claimed yet
    /// (diagnostics / tests). Does not claim anything.
    pub fn pending_notice_count(&self, session_id: Uuid) -> usize {
        self.list(session_id)
            .iter()
            .filter(|entry| entry.completion().is_some() && !entry.notice_claimed())
            .count()
    }

    /// Request termination of every running shell owned by `workspace_root`
    /// (synchronous safety net for `Runtime::drop`).
    pub fn request_kill_workspace(&self, workspace_root: &Path) -> usize {
        let entries: Vec<Arc<ShellEntry>> = {
            let inner = self.lock();
            inner
                .values()
                .flatten()
                .filter(|entry| {
                    entry.workspace_root() == workspace_root && entry.status().is_running()
                })
                .cloned()
                .collect()
        };
        let mut requested = 0;
        for entry in entries {
            if entry.request_kill(KillReason::Killed) {
                requested += 1;
            }
        }
        requested
    }

    /// Kill every running shell in `workspace_root` and wait (bounded by
    /// `grace`) for the supervisors to reap them, then drop all of the
    /// workspace's entries. Returns the number of shells that were running.
    ///
    /// `Runtime::shutdown` calls this so no background process group outlives
    /// the runtime that started it.
    pub async fn shutdown_workspace(&self, workspace_root: &Path, grace: Duration) -> usize {
        let entries: Vec<Arc<ShellEntry>> = {
            let inner = self.lock();
            inner
                .values()
                .flatten()
                .filter(|entry| entry.workspace_root() == workspace_root)
                .cloned()
                .collect()
        };
        let killed = self.terminate_and_wait(&entries, grace).await;
        let removed = self.remove_workspace(workspace_root);
        // T90: full log files are removed with the workspace's shells.
        remove_entry_logs(&removed);
        killed
    }

    /// Kill every running shell for `session_id`, wait (bounded by `grace`)
    /// and remove the session's entries. Returns the number of shells that
    /// were running.
    pub async fn shutdown_session(&self, session_id: Uuid, grace: Duration) -> usize {
        self.shutdown_sessions(&[session_id], grace).await
    }

    /// Like [`BackgroundShells::shutdown_session`] for several sessions (for
    /// example a session and its cascaded children).
    pub async fn shutdown_sessions(&self, sessions: &[Uuid], grace: Duration) -> usize {
        let entries: Vec<Arc<ShellEntry>> = {
            let inner = self.lock();
            sessions
                .iter()
                .filter_map(|session| inner.get(session))
                .flatten()
                .cloned()
                .collect()
        };
        let killed = self.terminate_and_wait(&entries, grace).await;
        {
            let mut inner = self.lock();
            for session in sessions {
                inner.remove(session);
            }
        }
        // T90: remove the deleted sessions' full log files and directories.
        remove_entry_logs(&entries);
        killed
    }

    /// Kill every registered shell in the process, bounded by `grace`, and
    /// clear the registry. Returns the number of shells that were running.
    pub async fn shutdown_all(&self, grace: Duration) -> usize {
        let entries: Vec<Arc<ShellEntry>> = {
            let inner = self.lock();
            inner.values().flatten().cloned().collect()
        };
        let killed = self.terminate_and_wait(&entries, grace).await;
        self.lock().clear();
        // T90: every registry log is removed with its entry.
        remove_entry_logs(&entries);
        killed
    }

    async fn terminate_and_wait(&self, entries: &[Arc<ShellEntry>], grace: Duration) -> usize {
        let running: Vec<Arc<ShellEntry>> = entries
            .iter()
            .filter(|entry| entry.status().is_running())
            .cloned()
            .collect();
        for entry in &running {
            entry.request_kill(KillReason::Killed);
        }
        if !running.is_empty() {
            let wait_all = async {
                for entry in &running {
                    let _ = entry.wait_for_completion().await;
                }
            };
            let _ = tokio::time::timeout(grace, wait_all).await;
        }
        running.len()
    }

    fn remove_workspace(&self, workspace_root: &Path) -> Vec<Arc<ShellEntry>> {
        let mut inner = self.lock();
        let mut removed = Vec::new();
        inner.retain(|_, entries| {
            entries.retain(|entry| {
                if entry.workspace_root() == workspace_root {
                    removed.push(Arc::clone(entry));
                    false
                } else {
                    true
                }
            });
            !entries.is_empty()
        });
        removed
    }

    /// Remove a session's finished entries without touching running shells
    /// (used by tests to keep the global registry clean). T90: the removed
    /// entries' log files are removed too.
    pub fn remove_finished(&self, session_id: Uuid) {
        let removed = {
            let mut inner = self.lock();
            let mut removed = Vec::new();
            if let Some(entries) = inner.get_mut(&session_id) {
                entries.retain(|entry| {
                    if entry.status().is_running() {
                        true
                    } else {
                        removed.push(Arc::clone(entry));
                        false
                    }
                });
            }
            if inner.get(&session_id).is_some_and(Vec::is_empty) {
                inner.remove(&session_id);
            }
            removed
        };
        remove_entry_logs(&removed);
    }
}

/// T90: best-effort removal of a shell's full log file and its session log
/// directory (only when the parent directory is a UUID-named session dir, so a
/// hostile path can never make this delete anything outside the log root).
fn remove_entry_logs(entries: &[Arc<ShellEntry>]) {
    for entry in entries {
        // Close before unlinking (especially on Windows). External entry
        // references must not keep the log readable after registry removal.
        *entry.retained_log.lock().unwrap_or_else(|p| p.into_inner()) = RetainedLog::Closed;
        let Some(path) = entry.log_path() else {
            continue;
        };
        let _ = std::fs::remove_file(path);
        let Some(parent) = path.parent() else {
            continue;
        };
        let is_session_dir = parent
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| Uuid::parse_str(name).ok())
            .is_some();
        if is_session_dir {
            // Fails harmlessly when other shells in the same session still have
            // log files; the last removal empties and deletes the directory.
            let _ = std::fs::remove_dir(parent);
        }
    }
}

/// Generate a fresh shell id: `sh_` + 8 lowercase hex characters from a v4
/// UUID.
pub fn new_shell_id() -> String {
    let simple = Uuid::new_v4().simple().to_string();
    let hex = &simple[..SHELL_ID_HEX_LEN];
    format!("{SHELL_ID_PREFIX}{hex}")
}

/// Whether `shell_id` is well-formed (`sh_` followed by 8 lowercase hex
/// characters). Malformed ids are rejected before any registry lookup.
pub fn is_valid_shell_id(shell_id: &str) -> bool {
    match shell_id.strip_prefix(SHELL_ID_PREFIX) {
        Some(rest) => {
            rest.len() == SHELL_ID_HEX_LEN
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        }
        None => false,
    }
}

/// Whether a custom-agent tool policy name selects `tool_name`.
///
/// The three background-shell tools belong to the `bash` family: a policy
/// naming `bash` (allowlist or deny map) covers `bash_output`, `bash_wait`
/// and `bash_kill` too. Every other name matches itself only.
pub fn policy_name_matches(policy_name: &str, tool_name: &str) -> bool {
    if policy_name == tool_name {
        return true;
    }
    policy_name == "bash" && matches!(tool_name, "bash_output" | "bash_wait" | "bash_kill")
}

/// Decode raw output for a completion notice: lossy UTF-8 with CRLF/CR
/// normalized to LF. ANSI escapes are left as-is here (the tools crate strips
/// them for `bash_output`); notices normally carry plain command output.
fn decode_for_notice(bytes: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(bytes);
    decoded.replace("\r\n", "\n").replace('\r', "\n")
}

/// Collapse whitespace and truncate a command for display.
pub fn command_preview(command: &str, max_chars: usize) -> String {
    let collapsed = command.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut preview: String = collapsed.chars().take(max_chars).collect();
    preview.push('…');
    preview
}

fn duration_ms(started_at: i64, completed_at: i64) -> u64 {
    u64::try_from(completed_at.saturating_sub(started_at).max(0)).unwrap_or(u64::MAX)
}

fn format_duration_ms(duration_ms: u64) -> String {
    if duration_ms < 1_000 {
        format!("{duration_ms} ms")
    } else {
        format!("{:.1} s", duration_ms as f64 / 1_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn completed_entry(
        session: Uuid,
        workspace: &Path,
        command: &str,
        code: i32,
    ) -> Arc<ShellEntry> {
        let entry = Arc::new(ShellEntry::new(session, workspace, command, Some(4242)));
        entry.append_output(b"hello from the shell\n");
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(code),
            signal: None,
            completed_at: entry.started_at() + 25,
        });
        entry
    }

    #[test]
    fn shell_ids_are_well_formed_and_validated() {
        let id = new_shell_id();
        assert!(is_valid_shell_id(&id), "generated id must be valid: {id}");
        assert_eq!(id.len(), SHELL_ID_PREFIX.len() + SHELL_ID_HEX_LEN);
        for bad in [
            "",
            "sh_",
            "sh_1234567",
            "sh_123456789",
            "sh_ABCDEF12",
            "sh_zzzzzzzz",
            "bash-1",
            "sh_1234567g",
        ] {
            assert!(!is_valid_shell_id(bad), "`{bad}` must be malformed");
        }
        for good in ["sh_00000000", "sh_deadbeef", "sh_01234567"] {
            assert!(is_valid_shell_id(good), "`{good}` must be valid");
        }
    }

    #[test]
    fn private_review_tail_wraps_without_widening_any_tool_window() {
        let entry = ShellEntry::new(Uuid::new_v4(), ".", "demo", None);
        let mut raw = Vec::new();
        for len in [
            0,
            1,
            113,
            BACKGROUND_OUTPUT_CAPACITY,
            REVIEW_BYTES / 2,
            333,
            REVIEW_BYTES,
            REVIEW_BYTES + 137,
            602,
        ] {
            let chunk = (0..len)
                .map(|i| ((raw.len() + i) % 251) as u8)
                .collect::<Vec<_>>();
            entry.append_output(&chunk);
            raw.extend(chunk);
            for (result, cap, asked) in [
                (entry.output(73), BACKGROUND_OUTPUT_CAPACITY, 73),
                (
                    entry.output(usize::MAX),
                    BACKGROUND_OUTPUT_CAPACITY,
                    usize::MAX,
                ),
                (entry.review_output(), REVIEW_BYTES, REVIEW_BYTES),
            ] {
                let n = raw.len().min(cap);
                let skip = raw.len() - n.min(asked);
                assert_eq!(result.bytes, raw[skip..]);
                assert_eq!(result.returned_bytes, raw.len() - skip);
                assert_eq!(result.retained_bytes, n);
                assert_eq!(result.dropped_bytes, skip as u64);
                assert_eq!(result.total_bytes, raw.len() as u64);
                assert_eq!(result.truncated, skip > 0);
            }
            assert!(entry.lock_output().bytes.capacity() <= REVIEW_BYTES);
        }
    }

    #[test]
    fn output_tail_keeps_only_the_newest_bytes_and_reports_truncation() {
        let entry = ShellEntry::new(Uuid::new_v4(), "/tmp/ws", "cat big", None);
        let chunk = vec![b'a'; BACKGROUND_OUTPUT_CAPACITY + 10];
        entry.append_output(&chunk);
        let full = entry.output(BACKGROUND_OUTPUT_CAPACITY);
        assert_eq!(full.total_bytes, (BACKGROUND_OUTPUT_CAPACITY + 10) as u64);
        assert_eq!(full.retained_bytes, BACKGROUND_OUTPUT_CAPACITY);
        assert_eq!(full.returned_bytes, BACKGROUND_OUTPUT_CAPACITY);
        assert_eq!(full.dropped_bytes, 10);
        assert!(full.truncated);
        // Only the newest capacity bytes survive: `a`*64K; the ring dropped 10.
        assert!(full.bytes.iter().all(|byte| *byte == b'a'));

        // Insert a marker at the start and end to prove which side survives.
        let entry = ShellEntry::new(Uuid::new_v4(), "/tmp/ws", "marker", None);
        entry.append_output(b"OLD-MARKER\n");
        for index in 0..8000 {
            entry.append_output(format!("line-{index:04}\n").as_bytes());
        }
        entry.append_output(b"NEW-MARKER\n");
        let window = entry.output(1024);
        assert!(window.truncated);
        assert_eq!(window.returned_bytes, 1024);
        assert_eq!(window.retained_bytes, BACKGROUND_OUTPUT_CAPACITY);
        assert!(window.total_bytes > BACKGROUND_OUTPUT_CAPACITY as u64);
        let text = String::from_utf8_lossy(&window.bytes);
        assert!(text.ends_with("NEW-MARKER\n"), "tail: {text}");
        assert!(!text.contains("OLD-MARKER"), "old output must be dropped");
        assert!(window.dropped_bytes > 0);
        // The full ring still holds the newest bytes only.
        let all = entry.output(BACKGROUND_OUTPUT_CAPACITY);
        let all_text = String::from_utf8_lossy(&all.bytes);
        assert!(all_text.ends_with("NEW-MARKER\n"));
        assert!(!all_text.contains("OLD-MARKER"));
    }

    #[test]
    fn notice_claim_is_single_delivery_and_render_is_bounded() {
        let registry = BackgroundShells::new();
        let session = Uuid::new_v4();
        let workspace = Path::new("/tmp/ws-notice");
        let entry = Arc::new(ShellEntry::new(
            session,
            workspace,
            "sleep 2; echo BGDONE",
            Some(77),
        ));
        entry.append_output(b"BGDONE\n");
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: entry.started_at() + 2_050,
        });
        registry.register(Arc::clone(&entry)).expect("register");

        let notices = registry.take_pending_notices(session);
        assert_eq!(notices.len(), 1);
        let notice = &notices[0];
        assert_eq!(notice.shell_id, entry.id());
        assert_eq!(notice.notification_id, entry.notification_id());
        assert_eq!(notice.status, ShellStatus::Exited);
        assert_eq!(notice.exit_code, Some(0));
        assert!(notice.output_tail.contains("BGDONE"));
        assert_eq!(notice.duration_ms, 2_050);
        let rendered = notice.render();
        assert!(rendered.starts_with(&format!(
            "<background-result shell_id=\"{}\" status=\"exited\" exit_code=\"0\">",
            entry.id()
        )));
        assert!(rendered.contains("BGDONE"));
        assert!(rendered.contains("sleep 2; echo BGDONE"));
        assert!(rendered.ends_with("</background-result>"));
        assert!(!rendered.contains("Output tail: (no output)"));

        // Second take: already claimed, and the entry still serves output.
        assert!(registry.take_pending_notices(session).is_empty());
        assert!(!entry.claim_notice());
        assert_eq!(registry.pending_notice_count(session), 0);
        let output = entry.output(1024);
        assert_eq!(String::from_utf8_lossy(&output.bytes), "BGDONE\n");
    }

    #[test]
    fn notice_tail_is_bounded_and_reports_truncation() {
        let registry = BackgroundShells::new();
        let session = Uuid::new_v4();
        let entry = Arc::new(ShellEntry::new(session, "/tmp/ws", "big", None));
        for index in 0..5000 {
            entry.append_output(format!("line-{index:04}-abcdefghij\n").as_bytes());
        }
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: entry.started_at() + 10,
        });
        registry.register(Arc::clone(&entry)).expect("register");
        let notices = registry.take_pending_notices(session);
        assert_eq!(notices.len(), 1);
        let notice = &notices[0];
        assert!(notice.truncated);
        assert!(notice.output_tail_bytes <= NOTICE_OUTPUT_TAIL_BYTES);
        assert!(notice.output_tail.len() <= NOTICE_OUTPUT_TAIL_BYTES + 8);
        assert!(notice.output_tail.contains("line-4999-abcdefghij"));
        assert!(!notice.output_tail.contains("line-0000-abcdefghij"));
        assert!(notice.total_output_bytes > NOTICE_OUTPUT_TAIL_BYTES as u64);
        let rendered = notice.render();
        assert!(rendered.contains("use bash_output to read more"));
        assert!(rendered.len() < NOTICE_OUTPUT_TAIL_BYTES + 2_000);
    }

    #[test]
    fn registry_enforces_session_and_workspace_isolation() {
        let registry = BackgroundShells::new();
        let session_a = Uuid::new_v4();
        let session_b = Uuid::new_v4();
        let entry = completed_entry(session_a, Path::new("/tmp/ws-a"), "echo a", 0);
        registry.register(Arc::clone(&entry)).expect("register");

        assert!(registry
            .find(session_a, Path::new("/tmp/ws-a"), entry.id())
            .is_some());
        assert!(
            registry
                .find(session_b, Path::new("/tmp/ws-a"), entry.id())
                .is_none(),
            "another session must not look up the shell"
        );
        assert!(
            registry
                .find(session_a, Path::new("/tmp/ws-b"), entry.id())
                .is_none(),
            "another workspace must not look up the shell"
        );
        assert!(registry.take_pending_notices(session_b).is_empty());
        assert_eq!(registry.take_pending_notices(session_a).len(), 1);
        assert_eq!(registry.len(session_a), 1);
        assert!(registry.is_empty(session_b));
    }

    #[test]
    fn quit_review_sees_running_shells_across_sessions_without_claiming_notices() {
        let registry = BackgroundShells::new();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let done = completed_entry(first, Path::new("/tmp/ws"), "finished", 0);
        registry.register(done.clone()).unwrap();
        assert!(registry.running_notification_ids().is_empty());
        let running = Arc::new(ShellEntry::new(second, "/tmp/ws", "working", None));
        registry.register(running.clone()).unwrap();
        assert_eq!(
            registry.running_notification_ids(),
            [running.notification_id()]
        );
        running.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: running.started_at() + 1,
        });
        assert!(registry.running_notification_ids().is_empty());
        assert!(!done.notice_claimed() && !running.notice_claimed());
    }

    #[test]
    fn registry_evicts_oldest_finished_entries_and_caps_running_shells() {
        let registry = BackgroundShells::new();
        let session = Uuid::new_v4();
        for index in 0..MAX_SHELLS_PER_SESSION {
            let entry = completed_entry(session, Path::new("/tmp/ws"), "echo x", index as i32);
            registry.register(entry).expect("register");
        }
        assert_eq!(registry.len(session), MAX_SHELLS_PER_SESSION);
        let newest = completed_entry(session, Path::new("/tmp/ws"), "echo newest", 0);
        registry
            .register(Arc::clone(&newest))
            .expect("evict + register");
        assert_eq!(registry.len(session), MAX_SHELLS_PER_SESSION);
        assert!(registry
            .find(session, Path::new("/tmp/ws"), newest.id())
            .is_some());

        // A fresh session full of *running* shells refuses another spawn.
        let busy = Uuid::new_v4();
        for _ in 0..MAX_SHELLS_PER_SESSION {
            let running = Arc::new(ShellEntry::new(busy, "/tmp/ws", "sleep 30", None));
            registry.register(running).expect("register running");
        }
        assert_eq!(
            registry.ensure_capacity(busy),
            Err(ShellRegistryError::TooManyRunning {
                limit: MAX_SHELLS_PER_SESSION
            })
        );
    }

    #[test]
    fn start_kill_and_finish_are_first_writer_wins() {
        let entry = ShellEntry::new(Uuid::new_v4(), "/tmp/ws", "sleep 30", Some(9));
        assert_eq!(entry.status(), ShellStatus::Running);
        assert!(entry.subscribe_kill().borrow().is_none());
        assert!(entry.request_kill(KillReason::TimedOut));
        assert!(!entry.request_kill(KillReason::Killed), "first reason wins");
        assert_eq!(entry.kill_reason(), Some(KillReason::TimedOut));

        let timed_out = ShellCompletion {
            status: ShellStatus::TimedOut,
            exit_code: None,
            signal: Some(15),
            completed_at: entry.started_at() + 300,
        };
        entry.finish(timed_out);
        assert_eq!(entry.status(), ShellStatus::TimedOut);
        // A later finish (for example the supervisor classifying the wait
        // status differently) must not overwrite the first completion.
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: entry.started_at() + 999,
        });
        assert_eq!(entry.completion(), Some(timed_out));
        assert!(!entry.request_kill(KillReason::Killed));
    }

    #[tokio::test]
    async fn shutdown_workspace_kills_running_shells_and_clears_entries() {
        let registry = BackgroundShells::new();
        let session = Uuid::new_v4();
        let entry = Arc::new(ShellEntry::new(
            session,
            "/tmp/ws-shutdown",
            "sleep 30",
            Some(11),
        ));
        registry.register(Arc::clone(&entry)).expect("register");
        // Simulate the tools supervisor: react to the kill request and finish.
        let supervisor_entry = Arc::clone(&entry);
        tokio::spawn(async move {
            let mut kill = supervisor_entry.subscribe_kill();
            loop {
                if supervisor_entry.kill_reason().is_some() {
                    break;
                }
                if kill.changed().await.is_err() {
                    break;
                }
            }
            supervisor_entry.finish(ShellCompletion {
                status: ShellStatus::Killed,
                exit_code: None,
                signal: Some(15),
                completed_at: now_millis(),
            });
        });
        let killed = registry
            .shutdown_workspace(Path::new("/tmp/ws-shutdown"), Duration::from_secs(2))
            .await;
        assert_eq!(killed, 1);
        assert_eq!(entry.status(), ShellStatus::Killed);
        assert!(
            registry.is_empty(session),
            "shutdown clears the workspace entries"
        );
        assert!(registry.take_pending_notices(session).is_empty());
    }

    #[tokio::test]
    async fn shutdown_session_only_touches_that_session() {
        let registry = BackgroundShells::new();
        let session_a = Uuid::new_v4();
        let session_b = Uuid::new_v4();
        let running_a = Arc::new(ShellEntry::new(session_a, "/tmp/ws", "sleep 30", Some(1)));
        let finished_b = completed_entry(session_b, Path::new("/tmp/ws"), "echo b", 0);
        registry
            .register(Arc::clone(&running_a))
            .expect("register a");
        registry
            .register(Arc::clone(&finished_b))
            .expect("register b");
        let supervisor_entry = Arc::clone(&running_a);
        tokio::spawn(async move {
            let mut kill = supervisor_entry.subscribe_kill();
            while supervisor_entry.kill_reason().is_none() && kill.changed().await.is_ok() {}
            supervisor_entry.finish(ShellCompletion {
                status: ShellStatus::Killed,
                exit_code: None,
                signal: Some(15),
                completed_at: now_millis(),
            });
        });
        let killed = registry
            .shutdown_session(session_a, Duration::from_secs(2))
            .await;
        assert_eq!(killed, 1);
        assert!(registry.is_empty(session_a));
        assert_eq!(registry.len(session_b), 1, "other session is untouched");
        assert_eq!(registry.take_pending_notices(session_b).len(), 1);
    }

    #[test]
    fn killed_and_timed_out_notices_render_honest_status() {
        let session = Uuid::new_v4();
        let entry = Arc::new(ShellEntry::new(
            session,
            "/tmp/ws",
            "sleep 30 & wait",
            Some(5),
        ));
        entry.append_output(b"partial output\n");
        entry.finish(ShellCompletion {
            status: ShellStatus::Killed,
            exit_code: None,
            signal: Some(15),
            completed_at: entry.started_at() + 40,
        });
        let registry = BackgroundShells::new();
        registry.register(Arc::clone(&entry)).expect("register");
        let notices = registry.take_pending_notices(session);
        assert_eq!(notices.len(), 1);
        let rendered = notices[0].render();
        assert!(rendered.starts_with(&format!(
            "<background-result shell_id=\"{}\" status=\"killed\" signal=\"15\">",
            entry.id()
        )));
        assert!(rendered.contains("was killed"));
        assert!(rendered.contains("partial output"));

        let timed_out = Arc::new(ShellEntry::new(
            Uuid::new_v4(),
            "/tmp/ws",
            "sleep 30",
            Some(6),
        ));
        timed_out.finish(ShellCompletion {
            status: ShellStatus::TimedOut,
            exit_code: None,
            signal: Some(9),
            completed_at: timed_out.started_at() + 300,
        });
        let registry2 = BackgroundShells::new();
        registry2
            .register(Arc::clone(&timed_out))
            .expect("register");
        let notices = registry2.take_pending_notices(timed_out.session_id());
        let rendered = notices[0].render();
        assert!(rendered.contains("status=\"timed_out\""));
        assert!(rendered.contains("stopped by its background timeout"));
        assert!(rendered.contains("Output tail: (no output)"));
    }

    #[test]
    fn policy_names_cover_the_bash_family() {
        for tool in ["bash", "bash_output", "bash_wait", "bash_kill"] {
            assert!(policy_name_matches("bash", tool), "bash covers {tool}");
            assert!(policy_name_matches(tool, tool));
        }
        assert!(!policy_name_matches("read", "bash_output"));
        assert!(!policy_name_matches("bash_output", "bash_wait"));
        assert!(!policy_name_matches("bash", "bashx"));
    }

    #[test]
    fn completion_events_broadcast_registered_transitions_once_and_never_claim_notices() {
        let registry = BackgroundShells::new();
        let mut events = registry.subscribe_completions();
        let session = Uuid::new_v4();
        let workspace = Path::new("/tmp/ws-events");

        // A shell that finished before registration does not replay an event
        // when it is registered (subscribers only observe live transitions).
        let pre_finished = completed_entry(session, workspace, "echo pre", 0);
        registry
            .register(Arc::clone(&pre_finished))
            .expect("register pre-finished");
        assert!(
            events.try_recv().is_err(),
            "pre-finished registration must not emit a completion event"
        );

        let running = Arc::new(ShellEntry::new(session, workspace, "sleep 1", Some(123)));
        registry
            .register(Arc::clone(&running))
            .expect("register running");
        running.append_output(b"event output\n");
        let completion = ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(3),
            signal: None,
            completed_at: running.started_at() + 12,
        };
        running.finish(completion);

        let event = events.try_recv().expect("completion event broadcast");
        assert_eq!(event.session_id, session);
        assert_eq!(event.workspace_root, workspace);
        assert_eq!(event.shell_id, running.id());
        assert_eq!(event.status(), ShellStatus::Exited);
        assert_eq!(event.exit_code(), Some(3));
        assert_eq!(event.completion, completion);

        // First completion wins: a second finish never broadcasts again.
        running.finish(ShellCompletion {
            status: ShellStatus::Killed,
            exit_code: None,
            signal: Some(9),
            completed_at: running.started_at() + 99,
        });
        assert!(
            events.try_recv().is_err(),
            "a duplicate finish must not broadcast a second event"
        );

        // The event is only a wake-up: both notices are still unclaimed.
        assert_eq!(registry.pending_notice_count(session), 2);
        let notices = registry.take_pending_notices(session);
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().any(|notice| notice.shell_id == running.id()));
    }

    #[test]
    fn notice_and_render_point_at_the_full_log_when_one_exists() {
        let registry = BackgroundShells::new();
        let session = Uuid::new_v4();
        let entry = Arc::new(ShellEntry::new(session, "/tmp/ws", "echo log", None));
        let path = PathBuf::from(format!(
            "/state/opencode-rs/background-shells/{session}/{}.log",
            entry.id()
        ));
        entry.set_log_path(path.clone());
        // First call wins; a second path is ignored.
        entry.set_log_path(PathBuf::from("/tmp/ignored.log"));
        assert_eq!(entry.log_path(), Some(path.as_path()));
        entry.append_output(b"logged line\n");
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: entry.started_at() + 5,
        });
        registry.register(Arc::clone(&entry)).expect("register");
        let notices = registry.take_pending_notices(session);
        assert_eq!(notices.len(), 1);
        let notice = &notices[0];
        assert_eq!(
            notice.log_path.as_deref(),
            Some(crate::normalize_path(&path).as_str())
        );
        let rendered = notice.render();
        assert!(rendered.contains(&format!("Full log: {}\n", crate::normalize_path(&path))));
        assert!(rendered.contains("logged line"));
        assert!(rendered.ends_with("</background-result>"));

        // Without a log the notice/render stay exactly as before T90.
        let plain = ShellEntry::new(Uuid::new_v4(), "/tmp/ws", "echo plain", None);
        assert!(plain.log_path().is_none());
        let registry_plain = BackgroundShells::new();
        let plain = Arc::new(plain);
        plain.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: plain.started_at() + 1,
        });
        registry_plain
            .register(Arc::clone(&plain))
            .expect("register plain");
        let plain_notice = registry_plain
            .take_pending_notices(plain.session_id())
            .remove(0);
        assert!(plain_notice.log_path.is_none());
        assert!(!plain_notice.render().contains("Full log:"));
    }

    #[test]
    fn log_paths_are_state_dir_scoped_and_reject_malformed_shell_ids() {
        let state_root = Path::new("/tmp/state-root");
        let root = background_log_root(state_root);
        assert_eq!(
            root,
            PathBuf::from("/tmp/state-root/opencode-rs/background-shells")
        );
        let session = Uuid::new_v4();
        let path = shell_log_path(&root, session, "sh_deadbeef").expect("valid id path");
        assert_eq!(path, root.join(session.to_string()).join("sh_deadbeef.log"));
        assert!(shell_log_path(&root, session, "../escape").is_none());
        assert!(shell_log_path(&root, session, "sh_DEADBEEF").is_none());
        assert!(shell_log_path(&root, session, "").is_none());
    }

    #[test]
    fn eviction_and_remove_finished_clean_up_full_log_files_and_session_dirs() {
        let base = std::env::temp_dir().join(format!("opencode-bg-log-evict-{}", Uuid::new_v4()));
        let session = Uuid::new_v4();
        let workspace = Path::new("/tmp/ws-logs");
        let registry = BackgroundShells::new();
        let mut entries = Vec::new();
        for index in 0..MAX_SHELLS_PER_SESSION {
            let entry = completed_entry(session, workspace, "echo x", index as i32);
            let path = shell_log_path(&base, session, entry.id()).expect("valid shell id");
            std::fs::create_dir_all(path.parent().expect("session log dir"))
                .expect("create session log dir");
            std::fs::write(&path, b"full log\n").expect("write log");
            entry.set_log_path(path);
            registry.register(Arc::clone(&entry)).expect("register");
            entries.push(entry);
        }
        let first_path = entries[0]
            .log_path()
            .expect("first entry has a log")
            .to_path_buf();
        assert!(first_path.exists());

        // One more finished shell evicts the oldest finished entry and its log.
        let newest = completed_entry(session, workspace, "echo newest", 0);
        let newest_path = shell_log_path(&base, session, newest.id()).expect("valid id");
        std::fs::create_dir_all(newest_path.parent().expect("dir")).expect("create dir");
        std::fs::write(&newest_path, b"newest\n").expect("write newest log");
        newest.set_log_path(newest_path.clone());
        registry
            .register(Arc::clone(&newest))
            .expect("evict + register");
        assert_eq!(registry.len(session), MAX_SHELLS_PER_SESSION);
        assert!(
            !first_path.exists(),
            "evicting the oldest finished shell removes its full log file"
        );
        assert!(newest_path.exists());

        // remove_finished drops the remaining finished logs and the session dir.
        let session_dir = session_log_dir(&base, session);
        assert!(session_dir.is_dir());
        registry.remove_finished(session);
        assert!(registry.is_empty(session));
        assert!(!newest_path.exists());
        assert!(!session_dir.exists(), "empty session log dir is removed");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn shutdown_session_removes_the_sessions_full_logs_and_directory() {
        let base =
            std::env::temp_dir().join(format!("opencode-bg-log-shutdown-{}", Uuid::new_v4()));
        let session = Uuid::new_v4();
        let other_session = Uuid::new_v4();
        let registry = BackgroundShells::new();
        let mut paths = Vec::new();
        for (owner, command) in [
            (session, "echo one"),
            (session, "echo two"),
            (other_session, "echo other"),
        ] {
            let entry = completed_entry(owner, Path::new("/tmp/ws-logs"), command, 0);
            let path = shell_log_path(&base, owner, entry.id()).expect("valid id");
            std::fs::create_dir_all(path.parent().expect("session dir")).expect("create dir");
            std::fs::write(&path, b"log\n").expect("write log");
            entry.set_log_path(path.clone());
            registry.register(Arc::clone(&entry)).expect("register");
            paths.push((owner, path));
        }
        let other_path = paths
            .iter()
            .find(|(owner, _)| *owner == other_session)
            .map(|(_, path)| path.clone())
            .expect("other session log");

        let killed = registry
            .shutdown_session(session, Duration::from_millis(50))
            .await;
        assert_eq!(killed, 0, "all entries were already finished");
        assert!(registry.is_empty(session));
        assert!(
            !session_log_dir(&base, session).exists(),
            "the deleted session's log directory is removed"
        );
        assert!(other_path.exists(), "another session's log is untouched");
        assert_eq!(registry.len(other_session), 1);

        let _ = registry.shutdown_all(Duration::from_millis(50)).await;
        assert!(!other_path.exists());
        assert!(!session_log_dir(&base, other_session).exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
