//! T81: real background shells — spawn/supervision plus the `bash_output`,
//! `bash_wait` and `bash_kill` tools.
//!
//! Both `bash { background: true }` and `bash { yield_ms: … }` use
//! `spawn_background`. The latter waits briefly for an inline result.
//! The command uses the same trusted shell selection, invocation flags,
//! confined `workdir` and provider API-key scrubbing as foreground commands.
//! Background commands use pipes for output and have closed stdin.
//! On Unix the child is placed in its own process group
//! (`process_group(0)`), so termination signals reach the shell and every
//! descendant it did not detach.
//!
//! # Output
//!
//! stdout and stderr are drained concurrently into one shared, bounded
//! in-memory tail ([`opencode_core::background_shells::BACKGROUND_OUTPUT_CAPACITY`]
//! = 64 KiB). Older bytes are dropped from that tail. `bash_output`
//! returns the **current tail** (never only new bytes since the previous read)
//! and decodes it exactly like the foreground shell: lossy UTF-8, CR/CRLF
//! normalized to LF, ANSI escapes stripped. A completion notice carries a
//! shorter bounded tail (4 KiB raw).
//!
//! T90: when the `bash` tool was built with a log root (the runtime passes
//! `<state_root>/opencode-rs/background-shells`), every captured chunk is ALSO
//! appended to a private full log file
//! `<log_root>/<session_uuid>/<shell_id>.log` (directories `0700`, file `0600`,
//! created exclusively and never through a symlink). The log stores the exact
//! raw stdout/stderr bytes in arrival order — ANSI escapes and CR/CRLF are
//! preserved, unlike the decoded `bash_output` tail — capped at
//! [`opencode_core::background_shells::BACKGROUND_LOG_CAP_BYTES`] (8 MiB) with
//! one explicit truncation marker; the in-memory tail still keeps the newest
//! 64 KiB. Log creation failure never blocks the shell: the shell simply runs
//! without a `Full log:` line. Logs survive shell exit / turn end so they can
//! be read later, and are removed on eviction, session deletion, workspace
//! switch and app shutdown; a hard crash leaves them under the state dir.
//!
//! T107: resolved env secrets are injected into the background shell after
//! provider `*_API_KEY` scrubbing. Configured values are redacted to `***` in
//! the in-memory tail, completion notices and the full log — the log is
//! written through a streaming redactor so a value split across pipe chunks is
//! still replaced, and the tool text labels it `Full log (redacted):`.
//!
//! # Lifecycle
//!
//! A supervisor task owns the child and awaits its exit. A second task watches
//! kill requests: on `bash_kill` / shutdown / session deletion it sends
//! SIGTERM to the process group, waits a short grace period, and sends SIGKILL
//! if the shell has not exited. A background `timeout_ms` requests the same
//! termination with [`KillReason::TimedOut`]; the first reason wins. When the
//! shell leader exits, the remaining process-group members are force-killed so
//! `cmd &` jobs do not leak as orphans. Statuses are `exited`, `killed` or
//! `timed_out`.
//!
//! Shutdown (`Runtime::shutdown` → `BackgroundShells::shutdown_workspace`)
//! requests kills and waits (bounded) for the supervisors to reap; a runtime
//! `drop` additionally requests kills for its workspace. A hard process crash
//! cannot run that cleanup, so a background command may outlive a crashed app
//! (documented limit; there is no external supervisor daemon).
//!
//! # Notices
//!
//! The supervisor records the completion in the session-scoped registry. The
//! agent runner claims pending notices at step boundaries (and at the final
//! boundary while the step budget allows one more provider call) and persists
//! them as synthetic user messages. `bash_wait` and `bash_kill` return the
//! final result inline and claim the notice themselves, so a result is never
//! reported twice. `bash_output` is a pure read: it does not claim the notice.
//! T90: the desktop `AppRuntime` also subscribes to the registry's completion
//! events and auto-resumes an idle session so the pending notice is delivered
//! without a user prompt; inline `bash_wait`/`bash_kill` still suppress it
//! because they claim the notice before the resume turn starts.

mod jobs;
mod log_pages;
pub(crate) mod yield_command;

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::background_shells::{
    command_preview, is_valid_shell_id, shell_log_path, BackgroundShells, KillReason,
    ShellCompletion, ShellEntry, ShellOutput, ShellStatus, BACKGROUND_LOG_CAP_BYTES,
    BACKGROUND_LOG_TRUNCATION_MARKER, BACKGROUND_OUTPUT_CAPACITY,
};
use opencode_core::permission::PermissionAction;
use opencode_core::secret_redaction::{Redactor, StreamingRedactor};
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::bash::{decode_output, is_history_selector, is_provider_api_key, ShellCommand};

/// Default trailing bytes returned by `bash_output` (16 KiB).
pub const DEFAULT_OUTPUT_MAX_BYTES: usize = 16 * 1024;

/// Largest trailing window `bash_output` will return (the whole 64 KiB ring).
pub const MAX_OUTPUT_MAX_BYTES: usize = BACKGROUND_OUTPUT_CAPACITY;

/// Longest `bash_output { wait_ms }` wait (30 s).
pub const MAX_OUTPUT_WAIT_MS: u64 = 30_000;

/// Default `bash_wait` timeout (30 s).
pub const DEFAULT_WAIT_TIMEOUT_MS: u64 = 30_000;

/// Longest `bash_wait` timeout (120 s); larger values are clamped.
pub const MAX_WAIT_TIMEOUT_MS: u64 = 120_000;

/// How long `bash_kill` waits for the process group to reap before returning
/// the current (still-running) snapshot.
pub const KILL_WAIT_MS: u64 = 10_000;

/// Largest accepted background `timeout_ms` (24 h); larger values are clamped.
pub const MAX_BACKGROUND_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1_000;

/// Grace between SIGTERM and SIGKILL when a background shell is stopped.
const KILL_GRACE: Duration = Duration::from_millis(1_000);

/// How long the supervisor waits for the pipe readers to observe EOF after
/// the shell leader and its process group are gone.
const READER_GRACE: Duration = Duration::from_millis(1_000);

/// How often a running `bash_output { wait_ms }` re-checks state at most (the
/// watch channels are the primary wake-up; this bounds any lost-notify risk).
const OUTPUT_POLL_MS: u64 = 50;

// ---------------------------------------------------------------------------
// Spawn + supervision
// ---------------------------------------------------------------------------

/// T107: the resolved env-secret state for one background spawn — the values
/// injected into the child environment and the matching redactor used for the
/// in-memory tail, full log and completion notice.
pub(crate) struct ShellSecrets<'a> {
    /// Effective `NAME → value` map (global with project overrides).
    pub env: &'a BTreeMap<String, String>,
    /// Redactor over every configured value for this workspace.
    pub redactor: &'a Redactor,
}

/// Configure an isolated shell with literal command text and scrubbed environment.
pub(crate) fn pipe_command(
    command: &ShellCommand<'_>,
    workdir: &Path,
    env: &BTreeMap<String, String>,
) -> Command {
    let mut command_builder = Command::new(&command.shell.program);
    command_builder.args(command.shell.flags);
    #[cfg(unix)]
    command_builder.arg(command.argument.as_ref());
    #[cfg(windows)]
    if command.shell.cmd() {
        // cmd parses its command text differently from CommandLineToArgvW.
        // Preserve user quotes; /S removes the single outer pair we supply.
        command_builder.raw_arg(format!("\"{}\"", command.argument));
    } else {
        command_builder.arg(command.argument.as_ref());
    }
    command_builder.current_dir(workdir);
    command_builder.stdin(Stdio::null());
    command_builder.stdout(Stdio::piped());
    command_builder.stderr(Stdio::piped());
    command_builder.kill_on_drop(true);
    scrub_command_env(&mut command_builder);
    // T107: inject the resolved env secrets after provider API-key scrubbing
    // so a user-defined `*_API_KEY`/token is available to the shell.
    for (name, value) in env {
        if !is_history_selector(name) {
            command_builder.env(name, value);
        }
    }
    // Own process group (and thus its own kill target) so termination reaches
    // the shell and every child it started.
    #[cfg(unix)]
    command_builder.process_group(0);
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        command_builder.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }

    command_builder
}

/// Start one supervised, noninteractive process. The caller either yields
/// immediately or holds this exact entry until its initial wait expires.
///
/// Called by [`crate::bash::BashTool`] after the workdir guard, permission
/// check and cancellation check. `timeout_ms` is the optional background
/// timeout (already clamped by the caller); `None` means no timeout.
/// `log_root` is the optional full-log root directory (T90); `None` disables
/// log files (direct tool callers and tests without an explicit state root).
/// T107: the resolved env secrets and the matching redactor travel together in
/// [`ShellSecrets`].
pub(crate) async fn spawn_background(
    command: &ShellCommand<'_>,
    workdir: &Path,
    ctx: &ToolContext,
    timeout_ms: Option<u64>,
    log_root: Option<&Path>,
    secrets: ShellSecrets<'_>,
) -> Result<(Arc<ShellEntry>, ToolOutput, CancellationToken), ToolError> {
    let session_id = ctx.session_id;
    let workspace_root = &ctx.workspace_root;
    let ShellSecrets { env, redactor } = secrets;
    let registry = BackgroundShells::global();
    registry
        .ensure_capacity(session_id)
        .map_err(|error| ToolError::Other(error.to_string()))?;

    #[cfg(windows)]
    let workdir = &crate::bash::windows_shell_directory(workdir)
        .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
    command.shell.check(workspace_root)?;
    let mut command_builder = pipe_command(command, workdir, env);
    let mut child = command_builder
        .spawn()
        .map_err(|error| ToolError::Io(format!("failed to spawn background shell: {error}")))?;
    let pid = child.id();
    #[cfg(unix)]
    let group = ShellGroup(pid);
    #[cfg(windows)]
    let group = {
        let job = child
            .raw_handle()
            .and_then(crate::bash::ProcessTree::from_handle);
        if job.is_none() && !matches!(child.try_wait(), Ok(Some(_))) {
            stop_unregistered_child(&mut child, &ShellGroup(None)).await;
            return Err(ToolError::Io(
                "failed to supervise the background shell's Windows job".into(),
            ));
        }
        ShellGroup(job)
    };
    let entry = Arc::new(
        ShellEntry::new(
            session_id,
            workspace_root.to_path_buf(),
            // Store only the safe display form. Clipping a raw command first
            // could expose part of a token in previews or completion notices.
            redactor.redact(command.original),
            pid,
        )
        .with_workdir(workdir)
        .with_origin(ctx.message_id),
    );
    // T107: snapshot the redactor on the entry (tail, notices) before any
    // output can arrive. The same snapshot feeds the full-log stream below.
    entry.set_redactor(redactor.clone());
    // T90: create the private full log file before supervision starts. A
    // failure is non-fatal: the shell runs without a full log (no `Full log:`
    // line, no path in metadata/output).
    let log = open_log(log_root, &entry, redactor);
    if let Err(error) = registry.register(Arc::clone(&entry)) {
        // The slot was taken between the capacity check and registration:
        // stop the just-spawned child so no unregistered process leaks, and
        // remove the log file created for the failed registration.
        stop_unregistered_child(&mut child, &group).await;
        if let Some(path) = entry.log_path() {
            let _ = std::fs::remove_file(path);
            if let Some(parent) = path.parent() {
                let _ = std::fs::remove_dir(parent);
            }
        }
        return Err(ToolError::Other(error.to_string()));
    }

    // During a yield wait the host must stop offering a handoff as soon
    // as the leader exits, even if descendants still hold a pipe open.
    let exited = CancellationToken::new();
    if matches!(child.try_wait(), Ok(Some(_))) {
        exited.cancel();
    }
    if let Some(timeout_ms) = timeout_ms {
        entry.set_deadline(tokio::time::Instant::now() + Duration::from_millis(timeout_ms));
    }
    tokio::spawn(supervise(
        child,
        Arc::clone(&entry),
        log,
        group,
        exited.clone(),
    ));
    let output = render_spawn(&entry, workdir, timeout_ms);
    Ok((entry, output, exited))
}

// ---------------------------------------------------------------------------
// T90: full log file
// ---------------------------------------------------------------------------

/// The writer hashes exactly the redacted bytes it successfully writes.
/// A write failure disables paging without disturbing shell execution.
#[derive(Debug)]
struct ShellLogState {
    file: Option<File>,
    written: usize,
    truncated: bool,
    digest: blake3::Hasher,
    redactor: StreamingRedactor,
}

impl ShellLogState {
    fn write_redacted(&mut self, bytes: &[u8]) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if self.truncated || bytes.is_empty() {
            return;
        }
        let take = bytes
            .len()
            .min(BACKGROUND_LOG_CAP_BYTES.saturating_sub(self.written));
        if file.write_all(&bytes[..take]).is_err() {
            self.file = None;
            return;
        }
        self.digest.update(&bytes[..take]);
        self.written += take;
        if take < bytes.len() {
            let marker = BACKGROUND_LOG_TRUNCATION_MARKER.as_bytes();
            if file.write_all(marker).is_err() {
                self.file = None;
                return;
            }
            self.digest.update(marker);
            self.truncated = true;
        }
    }
}

/// Shared full-log writer used by both pipe readers (stdout and stderr append
/// in arrival order, exactly like the in-memory tail).
#[derive(Debug)]
pub(crate) struct ShellLog {
    state: Mutex<ShellLogState>,
}

impl ShellLog {
    pub(crate) fn append(&self, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if bytes.is_empty() || state.truncated || state.file.is_none() {
            return;
        }
        let redacted = state.redactor.push_bytes(bytes);
        state.write_redacted(&redacted);
    }

    /// Flush the streaming redactor, seal the log and keep the original
    /// file descriptor for paging. No second pathname lookup is required.
    pub(crate) fn finish(&self, entry: &ShellEntry) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let flushed = std::mem::take(&mut state.redactor).finish();
        state.write_redacted(&flushed);
        if let Some(mut file) = state.file.take() {
            if file.flush().is_ok() {
                entry.retain_completed_log(file, *state.digest.finalize().as_bytes());
            }
        }
    }
}

/// Log failures never interrupt a command or advertise a nonexistent file.
pub(crate) fn open_log(
    root: Option<&Path>,
    entry: &ShellEntry,
    redactor: &Redactor,
) -> Option<Arc<ShellLog>> {
    let (path, log) = create_shell_log(root?, entry.session_id(), entry.id(), redactor).ok()?;
    entry.set_log_path(path);
    Some(log)
}

/// Create `dir` (and parents) with owner-only permissions, refusing a symlink
/// or non-directory at the final component. The state root's own parents are
/// trusted; the log root and per-session directory are ours and checked.
fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    let metadata = match std::fs::symlink_metadata(dir) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!(
                "cannot inspect background log directory {}: {error}",
                dir.display()
            ))
        }
    };
    match metadata {
        Some(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(format!(
                    "refusing symlinked background log directory {}",
                    dir.display()
                ));
            }
            if !metadata.is_dir() {
                return Err(format!(
                    "background log path {} is not a directory",
                    dir.display()
                ));
            }
        }
        None => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(dir).map_err(|error| {
                format!(
                    "cannot create background log directory {}: {error}",
                    dir.display()
                )
            })?;
            let created = std::fs::symlink_metadata(dir).map_err(|error| {
                format!(
                    "cannot inspect created background log directory {}: {error}",
                    dir.display()
                )
            })?;
            if created.file_type().is_symlink() || !created.is_dir() {
                return Err(format!(
                    "background log directory {} was replaced while creating it",
                    dir.display()
                ));
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Create the private full log file for `shell_id` under `log_root`:
/// `<log_root>/<session_uuid>/<shell_id>.log`, mode `0600`, created
/// exclusively (`create_new`; `O_NOFOLLOW` on Unix) so an existing file or
/// symlink is never followed or overwritten. Directories are `0700`.
fn create_shell_log(
    log_root: &Path,
    session_id: Uuid,
    shell_id: &str,
    redactor: &Redactor,
) -> Result<(PathBuf, Arc<ShellLog>), String> {
    let path = shell_log_path(log_root, session_id, shell_id)
        .ok_or_else(|| format!("invalid shell id `{shell_id}` for a log path"))?;
    ensure_private_dir(log_root)?;
    let session_dir = path
        .parent()
        .ok_or_else(|| "background log path has no session directory".to_owned())?;
    ensure_private_dir(session_dir)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(&path).map_err(|error| {
        format!(
            "cannot create background shell log {}: {error}",
            path.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // `mode` is subject to the process umask; set it explicitly so the log
        // is always owner-only.
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok((
        path,
        Arc::new(ShellLog {
            state: Mutex::new(ShellLogState {
                file: Some(file),
                written: 0,
                truncated: false,
                digest: blake3::Hasher::new(),
                redactor: redactor.streaming(),
            }),
        }),
    ))
}

/// Remove provider API-key variables from a background shell's inherited
/// environment, exactly like the foreground PTY builder.
fn scrub_command_env(command: &mut Command) {
    command.env_remove("OPENCODE_RS_DB");
    for (name, _value) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if is_provider_api_key(&text) || is_history_selector(&text) {
            command.env_remove(&name);
        }
    }
}

/// Best-effort termination of a child whose entry could not be registered.
async fn stop_unregistered_child(child: &mut Child, group: &ShellGroup) {
    signal_group(group, Signal::Kill);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

/// Supervise one background shell until it exits or is killed.
async fn supervise(
    mut child: Child,
    entry: Arc<ShellEntry>,
    log: Option<Arc<ShellLog>>,
    group: ShellGroup,
    exited: CancellationToken,
) {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = tokio::spawn(read_pipe(stdout, Arc::clone(&entry), log.clone()));
    let stderr_reader = tokio::spawn(read_pipe(stderr, Arc::clone(&entry), log.clone()));

    let kill_task = tokio::spawn(handle_kill_requests(Arc::clone(&entry), group.clone()));
    let timeout_task = entry.deadline().map(|deadline| {
        let entry = Arc::clone(&entry);
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline).await;
            entry.request_kill(KillReason::TimedOut);
        })
    });

    let wait_result = child.wait().await;
    exited.cancel();

    // The shell leader is gone: stop the timer and the kill watcher first so
    // no late signal can target a reaped PID, then kill anything still in the
    // process group (`cmd &` jobs the shell did not wait for) so nothing
    // outlives the shell.
    kill_task.abort();
    if let Some(task) = timeout_task {
        task.abort();
    }
    signal_group(&group, Signal::Kill);

    // Drain what the readers already buffered. A process that escaped the
    // group could hold a pipe open; never wait on it forever.
    drain_readers(stdout_reader, stderr_reader, READER_GRACE).await;
    // T107: readers are done; flush any bytes the log's streaming redactor
    // held back for a possible secret split across the final chunks.
    if let Some(log) = &log {
        log.finish(&entry);
    }

    let completion = classify_completion(wait_result, entry.kill_reason(), entry.started_at());
    entry.finish(completion);
}

/// Join both readers concurrently within the same grace window. Timeout
/// each handle independently, so a handle already joined on EOF can never
/// be polled again just because its sibling is still waiting for data.
async fn drain_readers(
    stdout: tokio::task::JoinHandle<()>,
    stderr: tokio::task::JoinHandle<()>,
    grace: Duration,
) {
    async fn drain(mut reader: tokio::task::JoinHandle<()>, grace: Duration) {
        if tokio::time::timeout(grace, &mut reader).await.is_err() {
            reader.abort();
            let _ = reader.await;
        }
    }
    tokio::join!(drain(stdout, grace), drain(stderr, grace));
}

/// Read one pipe until EOF or error, appending every chunk to the bounded tail.
/// T90: the same chunk is appended to the full log file when one exists; the
/// log writer enforces its cap and never fails the reader.
async fn read_pipe<R>(pipe: Option<R>, entry: Arc<ShellEntry>, log: Option<Arc<ShellLog>>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let Some(mut pipe) = pipe else {
        return;
    };
    let mut buffer = [0_u8; 8192];
    loop {
        match pipe.read(&mut buffer).await {
            Ok(0) => break,
            Ok(count) => {
                entry.append_output(&buffer[..count]);
                if let Some(log) = &log {
                    log.append(&buffer[..count]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Watch for a kill request and execute the SIGTERM → grace → SIGKILL sequence.
async fn handle_kill_requests(entry: Arc<ShellEntry>, group: ShellGroup) {
    let mut kill = entry.subscribe_kill();
    loop {
        if kill.borrow_and_update().is_some() {
            break;
        }
        if kill.changed().await.is_err() {
            return;
        }
    }
    signal_group(&group, Signal::Term);
    tokio::time::sleep(KILL_GRACE).await;
    // Only escalate if the shell is still running: an exited shell's PID/PGID
    // must not be signalled again (avoid PID-reuse races).
    if entry.completion().is_none() {
        signal_group(&group, Signal::Kill);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Term,
    Kill,
}

#[cfg(unix)]
#[derive(Clone)]
struct ShellGroup(Option<u32>);

#[cfg(windows)]
#[derive(Clone)]
struct ShellGroup(Option<crate::bash::ProcessTree>);

/// Send `signal` to the background shell's process group.
#[cfg(unix)]
fn signal_group(group: &ShellGroup, signal: Signal) {
    let Some(pid) = group.0 else {
        return;
    };
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    if pgid <= 0 {
        return;
    }
    let signal = match signal {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    // SAFETY: `pgid` is the positive process-group id the child was spawned
    // into with `process_group(0)`; `killpg` only sends a signal.
    let _ = unsafe { libc::killpg(pgid, signal) };
}

/// A retained job handle also covers descendants whose parent has exited.
/// Never run taskkill on a PID that the OS may already have reused.
#[cfg(windows)]
fn signal_group(group: &ShellGroup, _signal: Signal) {
    if let Some(job) = &group.0 {
        job.kill();
    }
}

/// Classify the child's wait status together with the recorded kill reason.
fn classify_completion(
    wait_result: std::io::Result<std::process::ExitStatus>,
    reason: Option<KillReason>,
    started_at: i64,
) -> ShellCompletion {
    let completed_at = opencode_core::now_millis().max(started_at);
    let status = match reason {
        Some(KillReason::Killed) => ShellStatus::Killed,
        Some(KillReason::TimedOut) => ShellStatus::TimedOut,
        None => ShellStatus::Exited,
    };
    match wait_result {
        Ok(wait_status) => ShellCompletion {
            status,
            exit_code: wait_status.code(),
            signal: exit_signal(&wait_status),
            completed_at,
        },
        Err(_) => ShellCompletion {
            status,
            exit_code: None,
            signal: None,
            completed_at,
        },
    }
}

#[cfg(unix)]
fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.signal()
}

#[cfg(not(unix))]
fn exit_signal(_status: &std::process::ExitStatus) -> Option<i32> {
    None
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn elapsed_ms(started_at: i64, now: i64) -> u64 {
    u64::try_from(now.saturating_sub(started_at).max(0)).unwrap_or(u64::MAX)
}

pub(crate) fn render_spawn(
    entry: &ShellEntry,
    workdir: &Path,
    timeout_ms: Option<u64>,
) -> ToolOutput {
    let timeout_line = match timeout_ms {
        Some(ms) => format!(
            "Timeout: {ms} ms (the shell is stopped and marked timed_out if it runs longer)"
        ),
        None => "Timeout: none (use bash_kill to stop it)".to_owned(),
    };
    let pid_line = match entry.pid() {
        Some(pid) => format!("PID: {pid}"),
        None => "PID: unknown".to_owned(),
    };
    // T107: when env-secret values are redacted from this shell's output the
    // full log is redacted too, so the label says so explicitly.
    let log_redacted = entry.redaction_active();
    let log_line = match entry.log_path() {
        Some(path) => format!(
            "{}: {}\n",
            full_log_label(log_redacted),
            opencode_core::normalize_path(path)
        ),
        None => String::new(),
    };
    let capacity = BACKGROUND_OUTPUT_CAPACITY;
    let output_line = if entry.log_path().is_some() {
        format!(
            "Output: in-memory tail buffer (last {capacity} bytes kept); full output is written to the log file"
        )
    } else {
        format!(
            "Output: in-memory tail buffer (last {capacity} bytes kept; no full log file is written)"
        )
    };
    let content = format!(
        "Background shell started; the command is running.\n\
Shell ID: {id}\n\
{pid_line}\n\
Status: running\n\
Command: {command}\n\
Workdir: {workdir}\n\
{log_line}\
{output_line}\n\
{timeout_line}\n\
\n\
You will be notified automatically when this shell exits; the notice includes its status and bounded output tail. Use bash_output {{ \"shell_id\": \"{id}\" }} to read the current output tail while it runs, or bash_wait {{ \"shell_id\": \"{id}\" }} to block until it exits. Do not poll with bash_output or sleep in a loop; keep working on anything that does not depend on the result.",
        id = entry.id(),
        command = command_preview(entry.command(), 200),
        workdir = opencode_core::normalize_path(workdir),
    );
    ToolOutput {
        content,
        diff: None,
        metadata: json!({
            "background": true,
            "shell_id": entry.id(),
            "pid": entry.pid(),
            "status": "running",
            "running": true,
            "exit_code": null,
            "command": entry.command(),
            "workdir": opencode_core::normalize_path(workdir),
            "started_at": entry.started_at(),
            "timeout_ms": timeout_ms,
            "output_buffer_bytes": BACKGROUND_OUTPUT_CAPACITY,
            "log_path": entry.log_path().map(opencode_core::normalize_path),
            "log_cap_bytes": entry.log_path().map(|_| BACKGROUND_LOG_CAP_BYTES),
            "log_redacted": entry.log_path().is_some() && log_redacted,
        }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

/// Keep the normal shell ID, controls and timeout information in the tool
/// text. The runner persists the text even when it omits tool metadata.
pub(crate) fn handed_off(mut result: ToolOutput, steered: bool) -> ToolOutput {
    result.content.insert_str(
        0,
        if steered {
            "A new user message moved this running command to the background. It is unfinished. Do not start another copy.\n"
        } else {
            "The user moved this running command to the background. It is unfinished. Do not start another copy.\n"
        },
    );
    result.metadata["handed_off"] = json!(true);
    result
}

/// Render the shell status + current output tail into a [`ToolOutput`].
///
/// `note` is an optional first line (`Wait result: …` / `Kill result: …`);
/// `footer` is appended after the output. Both are plain text for the model.
fn render_shell(
    entry: &Arc<ShellEntry>,
    max_bytes: usize,
    note: Option<&str>,
    footer: &str,
) -> ToolOutput {
    let output = entry.output(max_bytes);
    let completion = entry.completion();
    let status = completion
        .map(|completion| completion.status)
        .unwrap_or(ShellStatus::Running);
    let now = opencode_core::now_millis();
    let duration_ms = match completion {
        Some(completion) => elapsed_ms(entry.started_at(), completion.completed_at),
        None => elapsed_ms(entry.started_at(), now),
    };

    let mut content = String::new();
    if let Some(note) = note {
        content.push_str(note);
        content.push('\n');
    }
    content.push_str(&format!("Shell: {}\n", entry.id()));
    content.push_str(&format!("Status: {}\n", status.as_str()));
    if let Some(completion) = completion {
        if let Some(exit_code) = completion.exit_code {
            content.push_str(&format!("Exit code: {exit_code}\n"));
        }
        if let Some(signal) = completion.signal {
            content.push_str(&format!("Signal: {signal}\n"));
        }
        content.push_str(&format!("Duration: {duration_ms} ms\n"));
    } else {
        content.push_str(&format!("Running for: {duration_ms} ms\n"));
    }
    if let Some(pid) = entry.pid() {
        content.push_str(&format!("PID: {pid}\n"));
    }
    content.push_str(&format!(
        "Command: {}\n",
        command_preview(entry.command(), 200)
    ));
    let log_redacted = entry.redaction_active();
    if let Some(path) = entry.log_path() {
        content.push_str(&format!(
            "{}: {}\n",
            full_log_label(log_redacted),
            opencode_core::normalize_path(path)
        ));
    }
    push_output_tail(
        &mut content,
        &output,
        entry.log_path().is_some(),
        entry,
        log_redacted,
    );
    if completion.is_some() && entry.log_path().is_some() && output.truncated {
        content.push_str(
            "Use bash_output with this shell ID and offset=1 to page the retained log.\n",
        );
    }
    if !footer.is_empty() {
        content.push('\n');
        content.push_str(footer);
        content.push('\n');
    }

    ToolOutput {
        content,
        diff: None,
        metadata: json!({
            "shell_id": entry.id(),
            "status": status.as_str(),
            "running": status.is_running(),
            "exit_code": completion.and_then(|completion| completion.exit_code),
            "signal": completion.and_then(|completion| completion.signal),
            "pid": entry.pid(),
            "command": entry.command(),
            "started_at": entry.started_at(),
            "completed_at": completion.map(|completion| completion.completed_at),
            "duration_ms": duration_ms,
            "total_output_bytes": output.total_bytes,
            "retained_output_bytes": output.retained_bytes,
            "returned_output_bytes": output.returned_bytes,
            "dropped_output_bytes": output.dropped_bytes,
            "truncated": output.truncated,
            "log_path": entry.log_path().map(opencode_core::normalize_path),
            "log_cap_bytes": entry.log_path().map(|_| BACKGROUND_LOG_CAP_BYTES),
            "log_redacted": entry.log_path().is_some() && log_redacted,
        }),
        truncated: output.truncated,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

/// Label for the full-log path line. With env-secret redaction active the log
/// is scrubbed as it is written, so it is no longer a raw byte capture.
fn full_log_label(redacted: bool) -> &'static str {
    if redacted {
        "Full log (redacted)"
    } else {
        "Full log"
    }
}

fn push_output_tail(
    content: &mut String,
    output: &ShellOutput,
    has_full_log: bool,
    entry: &Arc<ShellEntry>,
    log_redacted: bool,
) {
    if output.total_bytes == 0 {
        content.push_str("Output: (no output yet)\n");
        return;
    }
    if output.truncated {
        if has_full_log {
            content.push_str(&format!(
                "Output tail (last {} of {} retained bytes; {} bytes total; truncated — earlier output is in the {}full log file):\n",
                output.returned_bytes,
                output.retained_bytes,
                output.total_bytes,
                if log_redacted { "redacted " } else { "" },
            ));
        } else {
            content.push_str(&format!(
                "Output tail (last {} of {} retained bytes; {} bytes total; truncated — older output was not kept):\n",
                output.returned_bytes, output.retained_bytes, output.total_bytes
            ));
        }
    } else {
        content.push_str(&format!("Output tail ({} bytes):\n", output.returned_bytes));
    }
    // T107: never hand an injected env-secret value to the model through the
    // output tail (bash_output / bash_wait / bash_kill all render here).
    let decoded = entry.redact_text(&decode_output(&output.bytes));
    content.push_str(decoded.trim_end_matches('\n'));
    content.push('\n');
}

fn add_metadata(mut output: ToolOutput, extra: Value) -> ToolOutput {
    if output.metadata.is_null() {
        output.metadata = extra;
        return output;
    }
    if let (Some(base), Value::Object(extra)) = (output.metadata.as_object_mut(), extra) {
        for (key, value) in extra {
            base.insert(key, value);
        }
    }
    output
}

/// Validate a shell id before permission / lookup.
fn validate_shell_id(shell_id: &str) -> Result<(), ToolError> {
    if is_valid_shell_id(shell_id) {
        Ok(())
    } else {
        Err(ToolError::InvalidInput(format!(
            "invalid shell id `{shell_id}`; expected `sh_` followed by 8 lowercase hex characters"
        )))
    }
}

/// Look up the shell inside this session and workspace only.
fn lookup_shell(ctx: &ToolContext, shell_id: &str) -> Result<Arc<ShellEntry>, ToolError> {
    BackgroundShells::global()
        .find(ctx.session_id, &ctx.workspace_root, shell_id)
        .ok_or_else(|| ToolError::NotFound(format!("background shell {shell_id} in this session")))
}

// ---------------------------------------------------------------------------
// bash_output
// ---------------------------------------------------------------------------

/// Arguments for `bash_output`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BashOutputArgs {
    shell_id: String,
    offset: Option<usize>,
    column: Option<usize>,
    limit: Option<usize>,
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    max_bytes: Option<usize>,
}

/// `bash_output { shell_id, wait_ms?, max_bytes? }` — read a background shell's
/// status and current output tail. Use `shell_id: "list"` for the session inventory.
#[derive(Debug, Default, Clone, Copy)]
pub struct BashOutputTool;

impl BashOutputTool {
    /// Create the `bash_output` tool.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for BashOutputTool {
    fn name(&self) -> &str {
        "bash_output"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "bash_output",
            "Read the status and current output tail of a background shell started with \
             `bash { background: true }`. Returns status (running/exited/killed/timed_out), exit \
             code when finished, PID, command and the tail of the bounded in-memory output buffer \
             (last 64 KiB retained); when a full log file exists the result also shows \
             `Full log: <path>` (output up to 8 MiB, kept until session shutdown; when credentials or env secrets \
             are configured for the workspace, configured secret values are redacted to `***` in \
             the tail, the log file and completion notices and the line reads \
             `Full log (redacted): <path>`). \
             Repeated calls return the current tail, not only new output \
             since the previous call. Use `bash_wait` to block until the shell exits; do not poll \
             in a loop. Reading output does not suppress the automatic completion notice. \
             Use shell_id `list` alone to discover running shells and unreported completions \
             in this session and workspace, with elapsed time and a short command preview. \
             For a completed shell with a retained full log, set offset=1 to read earlier output. \
             Follow the returned offset and column for more. Omit wait_ms and max_bytes when paging.",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {
                        "type": "string",
                        "description": "Shell id returned by `bash { background: true }` (sh_ followed by 8 hex characters), or `list` for the inventory."
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Read a completed shell's retained log from this 1-based line instead of the tail."
                    },
                    "column": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "1-based character on the first requested log line. Requires offset."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum log lines (default and cap 199). Requires offset."
                    },
                    "wait_ms": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "If greater than 0 and the shell is still running with no new output, wait up to this many milliseconds for new output or exit (default 0 = return immediately; max 30000). Prefer bash_wait when you need the final result."
                    },
                    "max_bytes": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum trailing bytes of output to return (default 16384, max 65536 = the whole retained tail)."
                    }
                },
                "additionalProperties": false,
                "required": ["shell_id"]
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Shell)
    }

    fn is_read_only(&self) -> bool {
        // Background shell tools stay out of Plan/Explore (like `bash`) and are
        // serialized with the other shell tools; `bash_output` is a pure read
        // of session-scoped state but still asks for `shell` permission.
        false
    }

    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        Vec::new()
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        let args: BashOutputArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        let page = log_pages::Page::parse(&args)?;
        if args.shell_id == "list" {
            if args.wait_ms.is_some() || args.max_bytes.is_some() {
                return Err(ToolError::InvalidInput(
                    "Use shell_id list without wait_ms or max_bytes".into(),
                ));
            }
            return jobs::inventory(ctx).await;
        }
        validate_shell_id(&args.shell_id)?;
        let wait_ms = args.wait_ms.unwrap_or(0).min(MAX_OUTPUT_WAIT_MS);
        let max_bytes = match args.max_bytes {
            None => DEFAULT_OUTPUT_MAX_BYTES,
            Some(0) => {
                return Err(ToolError::InvalidInput(
                    "max_bytes must be greater than 0".to_owned(),
                ))
            }
            Some(value) => value.min(MAX_OUTPUT_MAX_BYTES),
        };
        ctx.check_permission(
            PermissionAction::Shell,
            format!("bash_output {}", args.shell_id),
        )
        .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let entry = lookup_shell(ctx, &args.shell_id)?;

        if let Some(page) = page {
            return page.read(entry, ctx).await;
        }
        if wait_ms > 0 && entry.status().is_running() {
            tokio::select! {
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                _ = wait_for_output_or_exit(&entry, wait_ms) => {}
            }
        }

        let running = entry.status().is_running();
        let footer = if running {
            "The shell is still running. You will be notified when it exits; use bash_wait to block for the final result instead of polling."
        } else {
            "The shell has finished. bash_wait returns this final result inline and suppresses the completion notice; reading output here does not."
        };
        let output = render_shell(&entry, max_bytes, None, footer);
        Ok(add_metadata(
            output,
            json!({ "wait_ms": wait_ms, "max_bytes": max_bytes }),
        ))
    }
}

/// Wait until the shell exits, new output arrives, or `wait_ms` elapses.
async fn wait_for_output_or_exit(entry: &ShellEntry, wait_ms: u64) {
    let mut output_rx = entry.subscribe_output();
    let mut completion_rx = entry.subscribe_completion();
    let seen = *output_rx.borrow_and_update();
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        if entry.status().is_finished() || *output_rx.borrow_and_update() != seen {
            return;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        let slice = remaining.min(Duration::from_millis(OUTPUT_POLL_MS));
        tokio::select! {
            _ = tokio::time::sleep(slice) => {}
            changed = output_rx.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            changed = completion_rx.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// bash_wait
// ---------------------------------------------------------------------------

/// Arguments for `bash_wait`.
#[derive(Debug, Deserialize)]
struct BashWaitArgs {
    shell_id: String,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

/// `bash_wait { shell_id, timeout_ms? }` — block until a background shell exits
/// (or the timeout elapses) and return its final result inline.
#[derive(Debug, Default, Clone, Copy)]
pub struct BashWaitTool;

impl BashWaitTool {
    /// Create the `bash_wait` tool.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for BashWaitTool {
    fn name(&self) -> &str {
        "bash_wait"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "bash_wait",
             "Wait until a background shell exits or the timeout elapses, then return its status, \
             exit code, output tail and full-log path when available. Returning the final result here claims the completion \
             notice, so the shell is not announced again. If the timeout elapses first the shell \
             is still running, no notice is claimed, and the result has status running with \
             timed_out=true; call bash_wait again later instead of polling. Use it only when you \
             need the result before continuing.",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {
                        "type": "string",
                        "description": "Shell id returned by `bash { background: true }`, or `any` to return the next unreported completion in this session. A user message interrupts the wait without stopping the shell."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Maximum milliseconds to wait for exit (default 30000, max 120000; larger values are clamped). The shell is not killed when this wait times out."
                    }
                },
                "required": ["shell_id"]
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Shell)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        Vec::new()
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        let args: BashWaitArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        if args.shell_id != "any" {
            validate_shell_id(&args.shell_id)?;
        }
        let requested_timeout = args.timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS);
        if requested_timeout == 0 {
            return Err(ToolError::InvalidInput(
                "timeout_ms must be greater than 0".to_owned(),
            ));
        }
        let timeout_ms = requested_timeout.min(MAX_WAIT_TIMEOUT_MS);
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        if args.shell_id == "any" {
            return wait_any(ctx, timeout_ms).await;
        }
        ctx.check_permission(
            PermissionAction::Shell,
            format!("bash_wait {}", args.shell_id),
        )
        .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let entry = lookup_shell(ctx, &args.shell_id)?;

        let started = Instant::now();
        // `None` means the wait timed out with the shell still running.
        let completion = if entry.status().is_running() {
            let wait = entry.wait_for_completion();
            tokio::pin!(wait);
            tokio::select! {
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                result = tokio::time::timeout(Duration::from_millis(timeout_ms), &mut wait) => {
                    match result {
                        Ok(completion) => Some(completion),
                        Err(_) => entry.completion(),
                    }
                }
            }
        } else {
            entry.completion()
        };

        let (note, footer) = if completion.is_some() {
            // Inline final result: suppress the completion notice.
            entry.claim_notice();
            (
                "Wait result: the shell finished.".to_owned(),
                "The completion notice for this shell was suppressed because this wait returned the final result.",
            )
        } else {
            (
                format!(
                    "Wait result: still running after waiting {timeout_ms} ms (the shell was not killed)."
                ),
                "The shell is still running; call bash_wait again when you need the result, or continue other work and react to the completion notice. No notice was claimed by this timed-out wait.",
            )
        };
        let mut output = render_shell(&entry, DEFAULT_OUTPUT_MAX_BYTES, Some(&note), footer);
        output = add_metadata(
            output,
            json!({
                "timed_out": completion.is_none(),
                "timeout_ms": timeout_ms,
                "waited_ms": started.elapsed().as_millis() as u64,
            }),
        );
        Ok(output)
    }
}

/// Take a fixed snapshot before asking for access. An approval is always
/// for a concrete shell ID, so an "any" call cannot bypass per-shell rules.
async fn wait_any(ctx: &ToolContext, timeout_ms: u64) -> Result<ToolOutput, ToolError> {
    let registry = BackgroundShells::global();
    let mut events = registry.subscribe_completions();
    let mut entries: Vec<_> = registry
        .list(ctx.session_id)
        .into_iter()
        .filter(|entry| entry.workspace_root() == ctx.workspace_root && !entry.notice_claimed())
        .collect();
    for entry in &entries {
        ctx.check_permission(PermissionAction::Shell, format!("bash_wait {}", entry.id()))
            .await?;
    }
    let started = Instant::now();
    let deadline = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(deadline);
    loop {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        entries.retain(|entry| !entry.notice_claimed());
        if entries.is_empty() {
            return Ok(add_metadata(
                ToolOutput::text("No unreported background shells in this session."),
                json!({"status":"idle","timed_out":false,"waited_ms":started.elapsed().as_millis() as u64}),
            ));
        }
        if let Some((entry, _)) = entries
            .iter()
            .filter_map(|entry| entry.completion().map(|done| (entry, done.completed_at)))
            .min_by_key(|(_, time)| *time)
        {
            if !entry.claim_notice() {
                continue;
            }
            let output = render_shell(
                entry,
                DEFAULT_OUTPUT_MAX_BYTES,
                Some("Wait result: the shell finished."),
                "This completion was returned inline. Other shells keep their notices.",
            );
            return Ok(add_metadata(
                output,
                json!({"timeout_ms":timeout_ms,"timed_out":false,"waited_ms":started.elapsed().as_millis() as u64}),
            ));
        }
        // Completion events are only wakeups. Always consult the scoped
        // entries above, including after lag or unrelated workspace activity.
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
            _ = &mut deadline => {
                let ids: Vec<_> = entries.iter().map(|entry| entry.id()).collect();
                let now = opencode_core::now_millis();
                let status = entries.iter().map(|entry| {
                    format!("{} ({} ms)", entry.id(), elapsed_ms(entry.started_at(), now))
                }).collect::<Vec<_>>().join(", ");
                return Ok(add_metadata(
                    ToolOutput::text(format!("Still running: {status}. No notice was claimed.")),
                    json!({
                        "status": "running",
                        "shell_ids": ids,
                        "timed_out": true,
                        "timeout_ms": timeout_ms,
                        "waited_ms": started.elapsed().as_millis() as u64
                    }),
                ));
            }
            result = events.recv() => {
                if matches!(result, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                    return Err(ToolError::Other("Shell registry closed".into()));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// bash_kill
// ---------------------------------------------------------------------------

/// Arguments for `bash_kill`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BashKillArgs {
    shell_id: String,
    #[serde(default)]
    additional_shell_ids: Vec<String>,
}

/// `bash_kill { shell_id, additional_shell_ids? }` — terminate explicitly
/// selected process groups. A single shell returns its full output tail and
/// a batch returns a short status for each shell.
#[derive(Debug, Default, Clone, Copy)]
pub struct BashKillTool;

impl BashKillTool {
    /// Create the `bash_kill` tool.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for BashKillTool {
    fn name(&self) -> &str {
        "bash_kill"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "bash_kill",
            "Stop a background shell started with `bash { background: true }`. Sends SIGTERM to \
             the shell's whole process group, then SIGKILL after a short grace period, waits for \
             it to exit and returns the final status, output tail and full-log path when available. \
             Killing an already-finished \
             shell returns its final result. This claims the completion notice (no duplicate \
             notice follows). For a batch, supply additional_shell_ids alongside shell_id. \
             All selected shells must be authorized and available before any are stopped. \
             Batch results summarize each shell. Use bash_output with an individual ID for its tail.",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {
                        "type": "string",
                        "description": "Shell id returned by `bash { background: true }`."
                    },
                    "additional_shell_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "maxItems": opencode_core::background_shells::MAX_SHELLS_PER_SESSION - 1,
                        "description": "Other explicit shell IDs to stop with shell_id. Duplicates are ignored."
                    }
                },
                "additionalProperties": false,
                "required": ["shell_id"]
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Shell)
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn affected_paths(&self, _args: &Value) -> Vec<PathBuf> {
        Vec::new()
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        ctx.ensure_writable()?;
        let args: BashKillArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        if !args.additional_shell_ids.is_empty() {
            return jobs::kill_batch(ctx, args).await;
        }
        validate_shell_id(&args.shell_id)?;
        ctx.check_permission(
            PermissionAction::Shell,
            format!("bash_kill {}", args.shell_id),
        )
        .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let entry = lookup_shell(ctx, &args.shell_id)?;

        let was_running = entry.status().is_running();
        let mut kill_requested = false;
        if was_running {
            kill_requested = entry.request_kill(KillReason::Killed);
            // Let the supervisor run SIGTERM → grace → SIGKILL and reap. Even
            // if the turn is cancelled while waiting, the kill request stays
            // recorded and the supervisor finishes it; report cancellation.
            let wait = entry.wait_for_completion();
            tokio::pin!(wait);
            tokio::select! {
                _ = ctx.cancel.cancelled() => return Err(ToolError::Cancelled),
                _ = tokio::time::timeout(Duration::from_millis(KILL_WAIT_MS), &mut wait) => {}
            }
        }

        let finished = entry.status().is_finished();
        let note = if !was_running {
            "Kill result: the shell had already finished; returning its final result.".to_owned()
        } else if finished {
            format!(
                "Kill result: terminated (requested={kill_requested}); final status: {}.",
                entry.status().as_str()
            )
        } else {
            format!(
                "Kill result: kill was requested but the shell is still running after waiting {KILL_WAIT_MS} ms; its completion notice was not suppressed."
            )
        };
        let footer = if finished {
            "The completion notice for this shell was suppressed because this kill returned the final result."
        } else {
            "The kill request is recorded; the shell will be stopped by its supervisor and you will be notified when it exits."
        };
        // Only suppress the notice when the final result is actually returned.
        if finished {
            entry.claim_notice();
        }
        let mut output = render_shell(&entry, DEFAULT_OUTPUT_MAX_BYTES, Some(&note), footer);
        output = add_metadata(
            output,
            json!({
                "killed": finished && entry.kill_reason() == Some(KillReason::Killed),
                "kill_requested": kill_requested,
                "timed_out": false,
            }),
        );
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reader_grace_never_repolls_a_completed_sibling_or_leaves_a_reader_running() {
        for stdout_ready in [true, false] {
            let ready = tokio::spawn(async {});
            while !ready.is_finished() {
                tokio::task::yield_now().await;
            }
            let blocked = tokio::spawn(std::future::pending::<()>());
            let monitor = blocked.abort_handle();
            let (stdout, stderr) = if stdout_ready {
                (ready, blocked)
            } else {
                (blocked, ready)
            };
            drain_readers(stdout, stderr, Duration::from_millis(1)).await;
            assert!(monitor.is_finished());
        }
    }

    #[test]
    fn background_shell_tools_expose_shell_permission_and_mutating_metadata() {
        let tools: Vec<(Arc<dyn Tool>, &str)> = vec![
            (Arc::new(BashOutputTool::new()), "bash_output"),
            (Arc::new(BashWaitTool::new()), "bash_wait"),
            (Arc::new(BashKillTool::new()), "bash_kill"),
        ];
        for (tool, name) in tools {
            assert_eq!(tool.name(), name);
            let definition = tool.definition();
            assert_eq!(definition.name, name);
            assert_eq!(tool.permission_action(), Some(PermissionAction::Shell));
            assert!(!tool.is_read_only(), "{name} must stay out of Plan/Explore");
            assert_eq!(definition.parameters["required"], json!(["shell_id"]));
            assert_eq!(
                definition.parameters["properties"]["shell_id"]["type"],
                json!("string")
            );
            assert!(tool
                .affected_paths(&json!({ "shell_id": "sh_00000000" }))
                .is_empty());
        }
    }

    #[test]
    fn shell_id_validation_rejects_malformed_ids() {
        for bad in ["", "nope", "sh_123", "sh_ZZZZZZZZ", "sh_123456789"] {
            assert!(
                matches!(validate_shell_id(bad), Err(ToolError::InvalidInput(_))),
                "`{bad}` must be rejected as malformed"
            );
        }
        assert!(validate_shell_id("sh_0123abcd").is_ok());
    }

    #[test]
    fn output_tail_rendering_includes_status_exit_code_and_tail() {
        let session = Uuid::new_v4();
        let entry = Arc::new(ShellEntry::new(session, "/tmp/ws", "echo hi", Some(99)));
        entry.append_output(b"hi\n");
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: entry.started_at() + 12,
        });
        let output = render_shell(&entry, 1024, None, "footer");
        assert!(output.content.contains("Shell: "));
        assert!(output.content.contains("Status: exited"));
        assert!(output.content.contains("Exit code: 0"));
        assert!(output.content.contains("Output tail (3 bytes):\nhi"));
        assert!(output.content.ends_with("footer\n"));
        assert_eq!(output.metadata["status"], json!("exited"));
        assert_eq!(output.metadata["exit_code"], json!(0));
        assert_eq!(output.metadata["running"], json!(false));
        assert_eq!(output.metadata["total_output_bytes"], json!(3));
    }
}
