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
//! * Output is an in-memory **tail** ring of [`BACKGROUND_OUTPUT_CAPACITY`]
//!   bytes (64 KiB). Older bytes are dropped and counted; no full log file is
//!   written. Readers can ask for a smaller trailing window.
//! * A shell transitions to exactly one [`ShellCompletion`] (`exited`,
//!   `killed`, `timed_out`). The first completion wins. Completion is
//!   broadcast through a `tokio::sync::watch` channel so `bash_wait`,
//!   `bash_kill` and shutdown can await it race-free.
//! * A finished shell produces exactly one completion notice. The runner
//!   claims it via [`BackgroundShells::take_pending_notices`]; `bash_wait` and
//!   `bash_kill` claim it inline via [`ShellEntry::claim_notice`] because they
//!   already returned the final result to the model. A notice is delivered at
//!   most once.
//! * Entries are retained after exit (bounded to [`MAX_SHELLS_PER_SESSION`]
//!   per session; finished entries are evicted oldest-first when the session is
//!   full) so `bash_output` can still read the final tail. `Runtime::shutdown`
//!   (and desktop session deletion) kill running shells and remove entries.
//!
//! The process spawn/kill mechanics, bounded output decoding and the
//! `bash_output` / `bash_wait` / `bash_kill` tools live in
//! `crates/tools/src/background.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use tokio::sync::watch;
use uuid::Uuid;

use crate::now_millis;

/// Bytes of output retained per background shell (the most recent 64 KiB).
pub const BACKGROUND_OUTPUT_CAPACITY: usize = 64 * 1024;

/// Bytes of output tail included in a completion notice.
pub const NOTICE_OUTPUT_TAIL_BYTES: usize = 4 * 1024;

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

`bash` accepts `background: true` to start a long-running command (a dev server, watcher, or slow build) without blocking the turn. It returns immediately with a shell id and PID. A background command has **no timeout by default**; pass `timeout_ms` to stop it automatically and use `bash_kill { \"shell_id\": \"sh_…\" }` to stop it yourself. Background output is kept in a bounded in-memory tail (the last 64 KiB) — older output is discarded and no full log file is written.

Use `bash_output { \"shell_id\": \"sh_…\" }` to read the current output tail while it runs, and `bash_wait { \"shell_id\": \"sh_…\" }` to block until it exits (or its timeout elapses). Do not poll with `bash_output` or sleep in a loop: when a background shell exits you receive a `<background-result shell_id=\"…\" status=\"…\" exit_code=\"…\">` message in the conversation automatically. `bash_wait` / `bash_kill` return the final result inline and suppress that notice. Keep working on anything that does not depend on the result; only start a long-running server when the user asked for one.";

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
    /// Bytes currently retained in the ring (at most
    /// [`BACKGROUND_OUTPUT_CAPACITY`]).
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
    bytes: Vec<u8>,
    total_bytes: u64,
    dropped_bytes: u64,
}

impl OutputTail {
    fn append(&mut self, chunk: &[u8]) {
        let chunk_len = chunk.len() as u64;
        self.total_bytes = self.total_bytes.saturating_add(chunk_len);
        if chunk.len() >= BACKGROUND_OUTPUT_CAPACITY {
            // Keep only the newest capacity bytes of this chunk. Everything
            // previously retained is dropped as well.
            let keep_from = chunk.len() - BACKGROUND_OUTPUT_CAPACITY;
            self.dropped_bytes = self
                .dropped_bytes
                .saturating_add(self.bytes.len() as u64)
                .saturating_add(keep_from as u64);
            self.bytes.clear();
            self.bytes.extend_from_slice(&chunk[keep_from..]);
            return;
        }
        let overflow = (self.bytes.len() + chunk.len()).saturating_sub(BACKGROUND_OUTPUT_CAPACITY);
        if overflow > 0 {
            self.bytes.drain(..overflow);
            self.dropped_bytes = self.dropped_bytes.saturating_add(overflow as u64);
        }
        self.bytes.extend_from_slice(chunk);
    }

    fn window(&self, max_bytes: usize) -> ShellOutput {
        let limit = max_bytes.min(BACKGROUND_OUTPUT_CAPACITY);
        let retained_bytes = self.bytes.len();
        let start = retained_bytes.saturating_sub(limit);
        let bytes = self.bytes[start..].to_vec();
        let excluded_from_ring = self.dropped_bytes.saturating_add(start as u64);
        ShellOutput {
            returned_bytes: bytes.len(),
            retained_bytes,
            total_bytes: self.total_bytes,
            dropped_bytes: if start > 0 {
                // `dropped_bytes` reports all output not returned, including
                // the part of the retained ring excluded by `max_bytes`.
                self.dropped_bytes.saturating_add(start as u64)
            } else {
                self.dropped_bytes
            },
            truncated: excluded_from_ring > 0,
            bytes,
        }
    }
}

/// Shared state of one background shell.
///
/// Created by the `bash` tool after spawning the child; the supervisor task in
/// `opencode-tools` appends output, records the completion and performs
/// termination. The registry never spawns or signals processes itself.
#[derive(Debug)]
pub struct ShellEntry {
    id: String,
    session_id: Uuid,
    workspace_root: PathBuf,
    command: String,
    pid: Option<u32>,
    started_at: i64,
    output: Mutex<OutputTail>,
    completion: watch::Sender<Option<ShellCompletion>>,
    output_events: watch::Sender<u64>,
    kill: watch::Sender<Option<KillReason>>,
    notice_claimed: AtomicBool,
    notification_id: Uuid,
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
        Self {
            id: new_shell_id(),
            session_id,
            workspace_root: workspace_root.into(),
            command: command.into(),
            pid,
            started_at: now_millis(),
            output: Mutex::new(OutputTail::default()),
            completion,
            output_events,
            kill,
            notice_claimed: AtomicBool::new(false),
            notification_id: Uuid::new_v4(),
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

    /// Original command string.
    pub fn command(&self) -> &str {
        &self.command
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
    /// retained ring size).
    pub fn output(&self, max_bytes: usize) -> ShellOutput {
        self.lock_output().window(max_bytes)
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
        let _ = self.completion.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(completion);
                true
            } else {
                false
            }
        });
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
}

/// Shorthand for [`BackgroundShells::global`] (the process-global registry).
pub fn global() -> &'static BackgroundShells {
    BackgroundShells::global()
}

/// Process-global, session-scoped background shell registry.
#[derive(Debug, Default)]
pub struct BackgroundShells {
    inner: Mutex<HashMap<Uuid, Vec<Arc<ShellEntry>>>>,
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
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<Uuid, Vec<Arc<ShellEntry>>>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Make room for one more shell in `session_id`, evicting the oldest
    /// finished entries when the session is at [`MAX_SHELLS_PER_SESSION`].
    pub fn ensure_capacity(&self, session_id: Uuid) -> Result<(), ShellRegistryError> {
        let mut inner = self.lock();
        let entries = inner.entry(session_id).or_default();
        while entries.len() >= MAX_SHELLS_PER_SESSION {
            match entries
                .iter()
                .position(|entry| entry.status().is_finished())
            {
                Some(index) => {
                    entries.remove(index);
                }
                None => {
                    return Err(ShellRegistryError::TooManyRunning {
                        limit: MAX_SHELLS_PER_SESSION,
                    })
                }
            }
        }
        Ok(())
    }

    /// Register a newly spawned shell. Evicts the oldest finished entries of
    /// the same session when needed.
    pub fn register(&self, entry: Arc<ShellEntry>) -> Result<(), ShellRegistryError> {
        let session_id = entry.session_id;
        let mut inner = self.lock();
        let entries = inner.entry(session_id).or_default();
        if entries.iter().any(|existing| existing.id() == entry.id()) {
            return Err(ShellRegistryError::DuplicateId(entry.id().to_owned()));
        }
        while entries.len() >= MAX_SHELLS_PER_SESSION {
            match entries
                .iter()
                .position(|existing| existing.status().is_finished())
            {
                Some(index) => {
                    entries.remove(index);
                }
                None => {
                    return Err(ShellRegistryError::TooManyRunning {
                        limit: MAX_SHELLS_PER_SESSION,
                    })
                }
            }
        }
        entries.push(entry);
        Ok(())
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
        let entries = self.list(session_id);
        let mut notices = Vec::new();
        for entry in entries {
            let Some(completion) = entry.completion() else {
                continue;
            };
            if !entry.claim_notice() {
                continue;
            }
            let output = entry.output(NOTICE_OUTPUT_TAIL_BYTES);
            let output_tail = crate::background_shells::decode_for_notice(&output.bytes);
            notices.push(BackgroundNotice {
                shell_id: entry.id().to_owned(),
                notification_id: entry.notification_id(),
                session_id,
                command: entry.command().to_owned(),
                status: completion.status,
                exit_code: completion.exit_code,
                signal: completion.signal,
                started_at: entry.started_at(),
                completed_at: completion.completed_at,
                duration_ms: duration_ms(entry.started_at(), completion.completed_at),
                output_tail,
                output_tail_bytes: output.returned_bytes,
                total_output_bytes: output.total_bytes,
                truncated: output.truncated,
            });
        }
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
        self.remove_workspace(workspace_root);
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
        let mut inner = self.lock();
        for session in sessions {
            inner.remove(session);
        }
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

    fn remove_workspace(&self, workspace_root: &Path) {
        let mut inner = self.lock();
        inner.retain(|_, entries| {
            entries.retain(|entry| entry.workspace_root() != workspace_root);
            !entries.is_empty()
        });
    }

    /// Remove a session's finished entries without touching running shells
    /// (used by tests to keep the global registry clean).
    pub fn remove_finished(&self, session_id: Uuid) {
        let mut inner = self.lock();
        if let Some(entries) = inner.get_mut(&session_id) {
            entries.retain(|entry| entry.status().is_running());
        }
        if inner.get(&session_id).is_some_and(Vec::is_empty) {
            inner.remove(&session_id);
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
}
