//! T81: real background shells — spawn/supervision plus the `bash_output`,
//! `bash_wait` and `bash_kill` tools.
//!
//! `bash { background: true }` calls the crate-private `spawn_background` from [`crate::bash`].
//! The command runs through the same platform shell invocation
//! (`/bin/sh -c` / `%COMSPEC% /C`) in the same confined `workdir` with the same
//! provider API-key environment scrubbing as the foreground PTY shell, but
//! with **pipes** instead of a pseudo terminal and stdin connected to
//! `/dev/null`. On Unix the child is placed in its own process group
//! (`process_group(0)`), so termination signals reach the shell and every
//! descendant it did not detach.
//!
//! # Output
//!
//! stdout and stderr are drained concurrently into one shared, bounded
//! in-memory tail ([`opencode_core::background_shells::BACKGROUND_OUTPUT_CAPACITY`]
//! = 64 KiB). Older bytes are dropped, not persisted to a file. `bash_output`
//! returns the **current tail** (never only new bytes since the previous read)
//! and decodes it exactly like the foreground shell: lossy UTF-8, CR/CRLF
//! normalized to LF, ANSI escapes stripped. A completion notice carries a
//! shorter bounded tail (4 KiB raw).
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

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::background_shells::{
    command_preview, is_valid_shell_id, BackgroundShells, KillReason, ShellCompletion, ShellEntry,
    ShellOutput, ShellStatus, BACKGROUND_OUTPUT_CAPACITY,
};
use opencode_core::permission::PermissionAction;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use uuid::Uuid;

use crate::bash::{decode_output, is_provider_api_key, shell_invocation};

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

/// Spawn `command` as a detached background shell and return immediately.
///
/// Called by [`crate::bash::BashTool`] after the workdir guard, permission
/// check and cancellation check. `timeout_ms` is the optional background
/// timeout (already clamped by the caller); `None` means no timeout.
pub(crate) async fn spawn_background(
    command: &str,
    workdir: &Path,
    workspace_root: &Path,
    session_id: Uuid,
    timeout_ms: Option<u64>,
) -> Result<ToolOutput, ToolError> {
    let registry = BackgroundShells::global();
    registry
        .ensure_capacity(session_id)
        .map_err(|error| ToolError::Other(error.to_string()))?;

    let (program, flag, argument) = shell_invocation(command);
    let mut command_builder = Command::new(&program);
    command_builder.arg(flag).arg(argument);
    command_builder.current_dir(workdir);
    command_builder.stdin(Stdio::null());
    command_builder.stdout(Stdio::piped());
    command_builder.stderr(Stdio::piped());
    command_builder.kill_on_drop(false);
    scrub_command_env(&mut command_builder);
    // Own process group (and thus its own kill target) so termination reaches
    // the shell and every child it started.
    #[cfg(unix)]
    command_builder.process_group(0);
    #[cfg(windows)]
    {
        // CREATE_NEW_PROCESS_GROUP: a console Ctrl+C in the host does not reach
        // the background shell; tree termination uses `taskkill /T /F` by PID.
        command_builder.creation_flags(0x0000_0200);
    }

    let mut child = command_builder
        .spawn()
        .map_err(|error| ToolError::Io(format!("failed to spawn background shell: {error}")))?;
    let pid = child.id();
    let entry = Arc::new(ShellEntry::new(
        session_id,
        workspace_root.to_path_buf(),
        command.to_owned(),
        pid,
    ));
    if let Err(error) = registry.register(Arc::clone(&entry)) {
        // The slot was taken between the capacity check and registration:
        // stop the just-spawned child so no unregistered process leaks.
        stop_unregistered_child(&mut child).await;
        return Err(ToolError::Other(error.to_string()));
    }

    tokio::spawn(supervise(child, Arc::clone(&entry), timeout_ms));
    Ok(render_spawn(&entry, workdir, timeout_ms))
}

/// Remove provider API-key variables from a background shell's inherited
/// environment, exactly like the foreground PTY builder.
fn scrub_command_env(command: &mut Command) {
    for (name, _value) in std::env::vars_os() {
        if is_provider_api_key(&name.to_string_lossy()) {
            command.env_remove(&name);
        }
    }
}

/// Best-effort termination of a child whose entry could not be registered.
async fn stop_unregistered_child(child: &mut Child) {
    signal_group(child.id(), Signal::Kill);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

/// Supervise one background shell until it exits or is killed.
async fn supervise(mut child: Child, entry: Arc<ShellEntry>, timeout_ms: Option<u64>) {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut stdout_reader = tokio::spawn(read_pipe(stdout, Arc::clone(&entry)));
    let mut stderr_reader = tokio::spawn(read_pipe(stderr, Arc::clone(&entry)));

    let kill_task = tokio::spawn(handle_kill_requests(Arc::clone(&entry)));
    let timeout_task = timeout_ms.map(|timeout_ms| {
        let entry = Arc::clone(&entry);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
            entry.request_kill(KillReason::TimedOut);
        })
    });

    let wait_result = child.wait().await;

    // The shell leader is gone: stop the timer and the kill watcher first so
    // no late signal can target a reaped PID, then kill anything still in the
    // process group (`cmd &` jobs the shell did not wait for) so nothing
    // outlives the shell.
    kill_task.abort();
    if let Some(task) = timeout_task {
        task.abort();
    }
    signal_group(entry.pid(), Signal::Kill);

    // Drain what the readers already buffered. A process that escaped the
    // group could hold a pipe open; never wait on it forever.
    let drained = tokio::time::timeout(READER_GRACE, async {
        let _ = (&mut stdout_reader).await;
        let _ = (&mut stderr_reader).await;
    })
    .await;
    if drained.is_err() {
        stdout_reader.abort();
        stderr_reader.abort();
        let _ = stdout_reader.await;
        let _ = stderr_reader.await;
    }

    let completion = classify_completion(wait_result, entry.kill_reason(), entry.started_at());
    entry.finish(completion);
}

/// Read one pipe until EOF or error, appending every chunk to the bounded tail.
async fn read_pipe<R>(pipe: Option<R>, entry: Arc<ShellEntry>)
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
            Ok(count) => entry.append_output(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Watch for a kill request and execute the SIGTERM → grace → SIGKILL sequence.
async fn handle_kill_requests(entry: Arc<ShellEntry>) {
    let mut kill = entry.subscribe_kill();
    loop {
        if kill.borrow_and_update().is_some() {
            break;
        }
        if kill.changed().await.is_err() {
            return;
        }
    }
    signal_group(entry.pid(), Signal::Term);
    tokio::time::sleep(KILL_GRACE).await;
    // Only escalate if the shell is still running: an exited shell's PID/PGID
    // must not be signalled again (avoid PID-reuse races).
    if entry.completion().is_none() {
        signal_group(entry.pid(), Signal::Kill);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signal {
    Term,
    Kill,
}

/// Send `signal` to the background shell's process group.
#[cfg(unix)]
fn signal_group(pid: Option<u32>, signal: Signal) {
    let Some(pid) = pid else {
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

/// Windows fallback: terminate the process tree by PID with `taskkill /T /F`.
#[cfg(windows)]
fn signal_group(pid: Option<u32>, _signal: Signal) {
    let Some(pid) = pid else {
        return;
    };
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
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

fn render_spawn(entry: &Arc<ShellEntry>, workdir: &Path, timeout_ms: Option<u64>) -> ToolOutput {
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
    let content = format!(
        "Background shell started; the command is running.\n\
Shell ID: {id}\n\
{pid_line}\n\
Status: running\n\
Command: {command}\n\
Workdir: {workdir}\n\
Output: in-memory tail buffer (last {capacity} bytes kept; no full log file is written)\n\
{timeout_line}\n\
\n\
You will be notified automatically when this shell exits; the notice includes its status and bounded output tail. Use bash_output {{ \"shell_id\": \"{id}\" }} to read the current output tail while it runs, or bash_wait {{ \"shell_id\": \"{id}\" }} to block until it exits. Do not poll with bash_output or sleep in a loop; keep working on anything that does not depend on the result.",
        id = entry.id(),
        command = command_preview(entry.command(), 200),
        workdir = opencode_core::normalize_path(workdir),
        capacity = BACKGROUND_OUTPUT_CAPACITY,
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
        }),
        truncated: false,
        images: Vec::new(),
    }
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
    push_output_tail(&mut content, &output);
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
        }),
        truncated: output.truncated,
        images: Vec::new(),
    }
}

fn push_output_tail(content: &mut String, output: &ShellOutput) {
    if output.total_bytes == 0 {
        content.push_str("Output: (no output yet)\n");
        return;
    }
    if output.truncated {
        content.push_str(&format!(
            "Output tail (last {} of {} retained bytes; {} bytes total; truncated — older output was not kept):\n",
            output.returned_bytes, output.retained_bytes, output.total_bytes
        ));
    } else {
        content.push_str(&format!("Output tail ({} bytes):\n", output.returned_bytes));
    }
    let decoded = decode_output(&output.bytes);
    content.push_str(decoded.trim_end_matches('\n'));
    content.push('\n');
}

fn add_metadata(mut output: ToolOutput, extra: Value) -> ToolOutput {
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
struct BashOutputArgs {
    shell_id: String,
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    max_bytes: Option<usize>,
}

/// `bash_output { shell_id, wait_ms?, max_bytes? }` — read a background shell's
/// status and current output tail.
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
             (last 64 KiB retained). Repeated calls return the current tail, not only new output \
             since the previous call. Use `bash_wait` to block until the shell exits; do not poll \
             in a loop. Reading output does not suppress the automatic completion notice.",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {
                        "type": "string",
                        "description": "Shell id returned by `bash { background: true }` (sh_ followed by 8 hex characters)."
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
        let args: BashOutputArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        ctx.ensure_writable()?;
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
             exit code and output tail. Returning the final result here claims the completion \
             notice, so the shell is not announced again. If the timeout elapses first the shell \
             is still running, no notice is claimed, and the result has status running with \
             timed_out=true; call bash_wait again later instead of polling. Use it only when you \
             need the result before continuing.",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {
                        "type": "string",
                        "description": "Shell id returned by `bash { background: true }`."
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
        let args: BashWaitArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        ctx.ensure_writable()?;
        validate_shell_id(&args.shell_id)?;
        let requested_timeout = args.timeout_ms.unwrap_or(DEFAULT_WAIT_TIMEOUT_MS);
        if requested_timeout == 0 {
            return Err(ToolError::InvalidInput(
                "timeout_ms must be greater than 0".to_owned(),
            ));
        }
        let timeout_ms = requested_timeout.min(MAX_WAIT_TIMEOUT_MS);
        ctx.check_permission(
            PermissionAction::Shell,
            format!("bash_wait {}", args.shell_id),
        )
        .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let entry = lookup_shell(ctx, &args.shell_id)?;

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
                "waited_ms": timeout_ms,
            }),
        );
        Ok(output)
    }
}

// ---------------------------------------------------------------------------
// bash_kill
// ---------------------------------------------------------------------------

/// Arguments for `bash_kill`.
#[derive(Debug, Deserialize)]
struct BashKillArgs {
    shell_id: String,
}

/// `bash_kill { shell_id }` — terminate a background shell's process group and
/// return its final status and output tail.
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
             it to exit and returns the final status and output tail. Killing an already-finished \
             shell returns its final result. This claims the completion notice (no duplicate \
             notice follows).",
            json!({
                "type": "object",
                "properties": {
                    "shell_id": {
                        "type": "string",
                        "description": "Shell id returned by `bash { background: true }`."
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
        let args: BashKillArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        ctx.ensure_writable()?;
        validate_shell_id(&args.shell_id)?;
        ctx.check_permission(
            PermissionAction::Shell,
            format!("bash_kill {}", args.shell_id),
        )
        .await?;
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
