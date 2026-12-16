//! PTY-backed shell tool (owned by T1.B3).
//!
//! [`BashTool`] executes a shell command in an in-process pseudo terminal
//! created with `portable-pty`. On Unix the spawned shell is a session and
//! process-group leader (`setsid`), so a timeout or cancellation kills the
//! entire process group. On Windows the child is assigned to a Job Object and
//! the job is terminated instead.
//!
//! Output is drained concurrently with waiting for the child so a full PTY
//! buffer can never deadlock the command. The collected output is capped at
//! [`MAX_BASH_OUTPUT_BYTES`] with a truncation marker so a verbose command
//! cannot exhaust memory; the agent layer then applies its own LLM-bound cap.
//! Before returning, CR/CRLF line endings are normalized to LF, ANSI escape
//! sequences are stripped with `strip-ansi-escapes`, and exactly one
//! `Exit code: <n>` line is appended.
//!
//! The `workdir` is confined to the workspace, the permission target includes
//! an explicit workdir, and provider API-key environment variables are
//! scrubbed from the child environment so an approved command cannot read keys
//! that were only exported for the agent process.
//!
//! T107: when the tool is built with [`BashTool::with_env_secrets`], the
//! workspace's resolved env secrets are injected **after** provider scrubbing
//! (so a user-defined `*_API_KEY` secret works), and configured values are
//! redacted from the tool output — including timeout partial output — with
//! `***`. Background shells additionally redact their tail, full log and
//! completion notice; see [`crate::background`] and
//! [`opencode_core::secret_redaction`].

use std::collections::BTreeMap;
use std::io::Read;
#[cfg(windows)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use opencode_core::permission::PermissionAction;
use opencode_core::secret_redaction::Redactor;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use portable_pty::{
    native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::env_secrets::{redactor_for_values, EnvSecretProvider};
use crate::path_guard::guard_workspace_path;

/// Default command timeout in milliseconds when `timeout_ms` is omitted.
pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;

/// How long to wait for the PTY reader to observe EOF after the child exits.
const READER_GRACE: Duration = Duration::from_millis(500);
/// How long to wait for the PTY reader to observe the stop flag.
const READER_STOP_GRACE: Duration = Duration::from_millis(250);
/// How long to wait for a killed child to be reaped.
const REAP_GRACE: Duration = Duration::from_secs(5);
/// Poll interval used by the Unix PTY reader loop.
#[cfg(unix)]
const READER_POLL_MS: libc::c_int = 50;
/// Row count reported to the child terminal.
const PTY_ROWS: u16 = 24;
/// Column count reported to the child terminal.
const PTY_COLS: u16 = 120;

/// Maximum bytes of raw PTY output retained for one command (2 MiB).
///
/// The buffer is capped inside `append_output`; once the limit is reached a
/// marker is appended and further output is discarded. This bounds memory even
/// for a command that would otherwise produce unbounded output.
pub const MAX_BASH_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Marker appended to raw output when [`MAX_BASH_OUTPUT_BYTES`] is reached.
const BASH_TRUNCATION_MARKER: &str = "\n... [bash output truncated at 2 MiB] ...\n";

/// Shell command tool backed by an in-process PTY.
///
/// T90: the tool optionally carries a full-log root for background shells
/// (`<state_root>/opencode-rs/background-shells`). [`BashTool::new`] writes no
/// full logs (existing direct callers/tests keep the T81 behavior);
/// [`BashTool::with_log_root`] enables private per-shell log files, which the
/// shared runtime always does with the resolved state root.
#[derive(Debug, Default, Clone)]
pub struct BashTool {
    log_root: Option<PathBuf>,
    secrets: Option<Arc<dyn EnvSecretProvider>>,
}

impl BashTool {
    /// Create the `bash` tool.
    pub fn new() -> Self {
        Self::default()
    }

    /// T90: create the `bash` tool with full background-shell logs written
    /// under `log_root` (normally `<state_root>/opencode-rs/background-shells`).
    pub fn with_log_root(log_root: impl Into<PathBuf>) -> Self {
        Self {
            log_root: Some(log_root.into()),
            secrets: None,
        }
    }

    /// T107: create the `bash` tool with an env-secret provider. At every spawn
    /// the provider is asked for the effective `NAME → value` map of this
    /// runtime's workspace; the values are injected into the shell **after**
    /// provider `*_API_KEY` scrubbing, and they are redacted from the tool
    /// output (including timeout partial output), background tails, full logs
    /// and completion notices. A provider error is reported as a clean tool
    /// error instead of silently spawning a shell without secrets.
    pub fn with_env_secrets(mut self, provider: Arc<dyn EnvSecretProvider>) -> Self {
        self.secrets = Some(provider);
        self
    }

    /// Resolve the effective env secrets for the next spawn. Empty when no
    /// provider was configured (direct tool callers/tests keep the old
    /// behavior).
    fn resolve_secrets(&self) -> Result<BTreeMap<String, String>, ToolError> {
        match &self.secrets {
            None => Ok(BTreeMap::new()),
            Some(provider) => provider.resolve().map_err(|error| {
                ToolError::Other(format!(
                    "could not load env secrets for shell injection: {error}; fix or remove the secrets store and retry"
                ))
            }),
        }
    }

    /// Resolve the values to redact (may include an overridden global value
    /// that is not in the effective environment map).
    fn resolve_redaction_values(&self) -> Result<Vec<String>, ToolError> {
        match &self.secrets {
            None => Ok(Vec::new()),
            Some(provider) => provider.redaction_values().map_err(|error| {
                ToolError::Other(format!(
                    "could not load env secrets for output redaction: {error}; fix or remove the secrets store and retry"
                ))
            }),
        }
    }

    /// Root directory for full background-shell logs, when configured.
    pub(crate) fn background_log_root(&self) -> Option<&Path> {
        self.log_root.as_deref()
    }
}

/// Arguments accepted by [`BashTool`].
#[derive(Debug, Deserialize)]
struct BashArgs {
    command: String,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    background: bool,
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            "bash",
            "Execute a shell command. Foreground (the default) runs in an interactive PTY, returns \
             combined stdout/stderr with ANSI escapes stripped followed by the exit code, and is \
             killed together with its process group on timeout or cancellation. Set `background: true` \
             to start a long-running command (dev server, watcher, slow build) and return immediately \
             with a shell id and PID: the background shell survives the tool call and turn, has no \
             timeout unless `timeout_ms` is given, keeps only the last 64 KiB of output in memory, \
             and is managed with `bash_output` (read the output tail), `bash_wait` (block until exit) \
             and `bash_kill` (stop the process group). You are notified automatically when a \
             background shell exits; do not poll for it.",
            json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "Shell command string to execute."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Timeout in milliseconds before the command's process tree is killed. Foreground default 120000. With background: true there is no timeout unless this is given; an explicit background timeout stops the shell and records status timed_out."
                    },
                    "workdir": {
                        "type": "string",
                        "description": "Working directory for the command. Relative paths resolve against the session working directory."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Run the command in the background and return immediately with a shell id, PID and status running (useful for dev servers and long-running builds). Default false (foreground: wait for exit). You will be notified when the background shell exits; use bash_output to read its output tail, bash_wait to block for the final result, or bash_kill to stop it. Do not poll or sleep while waiting."
                    }
                },
                "required": ["command"]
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
        // Bash is serialized with the global mutation lock; no individual paths.
        Vec::new()
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: BashArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;

        ctx.ensure_writable()?;

        if args.timeout_ms == Some(0) {
            return Err(ToolError::InvalidInput(
                "timeout_ms must be greater than 0".to_owned(),
            ));
        }
        let timeout_ms = args.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);

        // Resolve and confine the workdir before asking for permission: the
        // canonical target is what the child will run in, and the permission
        // target includes an explicitly requested workdir so the user can see
        // where an approved command will run.
        let guarded_workdir = guard_workspace_path(ctx, args.workdir.as_deref().unwrap_or("."))?;
        let workdir = guarded_workdir.canonical;
        if !workdir.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "workdir is not a directory: {}",
                workdir.display()
            )));
        }
        let permission_target = match args.workdir.as_deref() {
            Some(_) => format!(
                "{}\n[workdir: {}]",
                args.command,
                opencode_core::path_util::normalize_path(&guarded_workdir.logical)
            ),
            None => args.command.clone(),
        };
        ctx.check_permission(PermissionAction::Shell, permission_target)
            .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }

        // T107: resolve the env secrets for this workspace at spawn time so a
        // secret added or rotated in Settings → Secrets applies to the next
        // command without rebuilding the runtime.
        let secrets = self.resolve_secrets()?;
        // Redact the union of the values about to be injected and every value
        // the store reports for this workspace. The union keeps a concurrent
        // rotation/removal between the two reads from leaving the injected
        // (possibly stale) value unredacted.
        let mut redaction_values: Vec<String> = secrets.values().cloned().collect();
        redaction_values.extend(self.resolve_redaction_values()?);
        let redactor = redactor_for_values(&redaction_values);

        if args.background {
            // T81: a background shell has no timeout unless one was requested;
            // an explicit background timeout stops the shell (`timed_out`).
            // The foreground default (120 s) is never applied to background
            // shells.
            let background_timeout = args
                .timeout_ms
                .map(|ms| ms.min(crate::background::MAX_BACKGROUND_TIMEOUT_MS));
            return crate::background::spawn_background(
                &args.command,
                &workdir,
                &ctx.workspace_root,
                ctx.session_id,
                background_timeout,
                self.background_log_root(),
                crate::background::ShellSecrets {
                    env: &secrets,
                    redactor: &redactor,
                },
            )
            .await;
        }

        run_command(
            &args.command,
            &workdir,
            timeout_ms,
            &ctx.cancel,
            &secrets,
            &redactor,
        )
        .await
    }
}

/// Open a PTY, spawn the shell, and supervise the child until exit, timeout,
/// or cancellation.
async fn run_command(
    command: &str,
    workdir: &Path,
    timeout_ms: u64,
    cancel: &CancellationToken,
    env: &BTreeMap<String, String>,
    redactor: &Redactor,
) -> Result<ToolOutput, ToolError> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: PTY_ROWS,
            cols: PTY_COLS,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| ToolError::Io(format!("failed to open pty: {error}")))?;

    let PtyPair { slave, master } = pair;
    let mut child = slave
        .spawn_command(shell_command(command, workdir, env))
        .map_err(|error| ToolError::Io(format!("failed to spawn shell: {error}")))?;
    // Close this process's copy of the slave side so the reader observes EOF
    // once the shell and every process attached to the terminal have exited.
    drop(slave);

    // portable-pty 0.9.0 creates ConPTY with PSEUDOCONSOLE_INHERIT_CURSOR. The
    // console host then sends a Device Status Report cursor-position query
    // (`ESC[6n`) and blocks the child until the terminal host answers. There is
    // no real terminal here, so answer it ourselves with a Cursor Position
    // Report (`ESC[1;1R`). Without this, every Windows command hangs before
    // producing output.
    //
    // Keep the writer alive for the lifetime of the command: closing ConPTY
    // stdin early terminates the child on Windows.
    #[cfg(windows)]
    let _pty_writer = {
        let mut writer = master
            .take_writer()
            .map_err(|error| ToolError::Io(format!("failed to take PTY writer: {error}")))?;
        writer.write_all(b"\x1b[1;1R").map_err(|error| {
            ToolError::Io(format!("failed to answer ConPTY cursor query: {error}"))
        })?;
        writer.flush().map_err(|error| {
            ToolError::Io(format!("failed to flush ConPTY cursor reply: {error}"))
        })?;
        writer
    };

    let mut guard = TreeGuard::new(
        ProcessTree::from_child(child.as_ref()),
        child.clone_killer(),
    );
    let output = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    // Keep the PTY master alive while the command runs: on Windows its
    // ConPTY handle owns the console lifetime, and closing it is what lets a
    // blocked reader observe EOF after the child has exited.
    let reader = spawn_reader(master.as_ref(), Arc::clone(&output), Arc::clone(&stop));
    let mut master = Some(master);
    let mut waiter = tokio::task::spawn_blocking(move || child.wait());

    let sleep = tokio::time::sleep(Duration::from_millis(timeout_ms));
    tokio::pin!(sleep);

    tokio::select! {
        _ = cancel.cancelled() => {
            guard.kill();
            if tokio::time::timeout(REAP_GRACE, &mut waiter).await.is_ok() {
                guard.disarm();
            }
            close_master(&mut master);
            let _ = collect_output(reader, stop, output).await;
            Err(ToolError::Cancelled)
        }
        _ = &mut sleep => {
            guard.kill();
            if tokio::time::timeout(REAP_GRACE, &mut waiter).await.is_ok() {
                guard.disarm();
            }
            close_master(&mut master);
            let raw = collect_output(reader, stop, output).await;
            Err(ToolError::Timeout(timeout_message(timeout_ms, &raw, redactor)))
        }
        joined = &mut waiter => match joined {
            Ok(Ok(status)) => {
                guard.disarm();
                close_master(&mut master);
                let raw = collect_output(reader, stop, output).await;
                Ok(tool_output(&raw, status.exit_code(), redactor))
            }
            Ok(Err(error)) => {
                close_master(&mut master);
                Err(ToolError::Io(format!(
                    "failed to wait for command: {error}"
                )))
            }
            Err(error) => {
                close_master(&mut master);
                Err(ToolError::Other(format!(
                    "command waiter task failed: {error}"
                )))
            }
        },
    }
}

/// Build the platform shell invocation for `command` in `workdir`.
///
/// `CommandBuilder::new` inherits the current process environment, minus
/// provider API-key variables (see [`scrub_provider_env`]).
#[cfg(unix)]
fn shell_command(command: &str, workdir: &Path, env: &BTreeMap<String, String>) -> CommandBuilder {
    let (program, flag, argument) = shell_invocation(command);
    let mut builder = CommandBuilder::new(program);
    builder.arg(flag);
    builder.arg(argument);
    builder.cwd(workdir);
    scrub_provider_env(&mut builder);
    inject_env(&mut builder, env);
    builder
}

/// Build the platform shell invocation for `command` in `workdir`.
#[cfg(windows)]
fn shell_command(command: &str, workdir: &Path, env: &BTreeMap<String, String>) -> CommandBuilder {
    let (program, flag, argument) = shell_invocation(command);
    let mut builder = CommandBuilder::new(program);
    builder.arg(flag);
    builder.arg(argument);
    builder.cwd(workdir);
    scrub_provider_env(&mut builder);
    inject_env(&mut builder, env);
    builder
}

/// T107: set the resolved env-secret values on a foreground PTY shell after
/// provider API-key scrubbing (so a user-defined `*_API_KEY` is injected only
/// because the user explicitly stored it as a secret).
fn inject_env(builder: &mut CommandBuilder, env: &BTreeMap<String, String>) {
    for (name, value) in env {
        builder.env(name, value);
    }
}

/// The platform shell invocation shared by the foreground PTY and the
/// background pipe shells: `/bin/sh -c <command>` on Unix and
/// `%COMSPEC% /C <command>` (falling back to `cmd.exe`) on Windows.
#[cfg(unix)]
pub(crate) fn shell_invocation(command: &str) -> (std::ffi::OsString, &'static str, String) {
    (
        std::ffi::OsString::from("/bin/sh"),
        "-c",
        command.to_owned(),
    )
}

/// The platform shell invocation shared by the foreground PTY and the
/// background pipe shells.
#[cfg(windows)]
pub(crate) fn shell_invocation(command: &str) -> (std::ffi::OsString, &'static str, String) {
    let shell = std::env::var_os("COMSPEC")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| std::ffi::OsString::from("cmd.exe"));
    (shell, "/C", command.to_owned())
}

/// Remove provider API-key variables from the child shell's inherited
/// environment so an approved command cannot read keys exported only for the
/// agent process. Other environment variables (`PATH`, `HOME`, locale, ...)
/// keep being inherited.
fn scrub_provider_env(builder: &mut CommandBuilder) {
    for (name, _value) in std::env::vars_os() {
        if is_provider_api_key(&name.to_string_lossy()) {
            builder.env_remove(&name);
        }
    }
}

/// Whether an environment variable name looks like a provider API key and
/// must be scrubbed from shell children (foreground and background alike).
///
/// Shared by the foreground PTY builder and the background pipe shell in
/// `crate::background`; also used by tests.
pub(crate) fn is_provider_api_key(name: &str) -> bool {
    name.ends_with("_API_KEY")
        || matches!(
            name,
            "ANTHROPIC_API_KEY" | "OPENAI_API_KEY" | "META_API_KEY"
        )
}

/// Format the tool output: decoded command output plus one exit-code line.
fn tool_output(raw: &[u8], exit_code: u32, redactor: &Redactor) -> ToolOutput {
    let mut content = redactor.redact(&decode_output(raw));
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&format!("Exit code: {exit_code}\n"));
    ToolOutput {
        content,
        diff: None,
        metadata: json!({ "exit_code": exit_code }),
        truncated: output_was_truncated(raw),
        images: Vec::new(),
    }
}

/// Build the timeout error message, including any partial output collected
/// before the process tree was killed.
fn timeout_message(timeout_ms: u64, raw: &[u8], redactor: &Redactor) -> String {
    let partial = redactor.redact(&decode_output(raw));
    let trimmed = partial.trim_end();
    let mut message = format!("command timed out after {timeout_ms} ms");
    if !trimmed.is_empty() {
        message.push_str("; partial output:\n");
        message.push_str(trimmed);
    }
    message
}

/// Convert raw PTY bytes into LLM-friendly text.
///
/// The bytes are decoded lossily as UTF-8, CR/CRLF line endings are normalized
/// to LF, and ANSI escape sequences are removed with `strip-ansi-escapes`.
pub(crate) fn decode_output(bytes: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(bytes);
    let normalized = normalize_newlines(&decoded);
    strip_ansi(&normalized)
}

/// Remove ANSI escape sequences while keeping horizontal tabs.
///
/// `strip-ansi-escapes` feeds text through a VTE parser that treats every C0
/// control except LF as a terminal command and drops it, tabs included. ANSI
/// escape sequences never contain a horizontal tab, so each tab-delimited
/// segment is stripped separately and the tabs are re-joined afterwards.
fn strip_ansi(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for (index, segment) in input.split('\t').enumerate() {
        if index > 0 {
            output.push('\t');
        }
        output.push_str(&strip_ansi_escapes::strip_str(segment));
    }
    output
}

/// Normalize CRLF and lone CR line endings to LF.
fn normalize_newlines(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut characters = input.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\r' {
            if characters.peek() == Some(&'\n') {
                characters.next();
            }
            output.push('\n');
        } else {
            output.push(character);
        }
    }
    output
}

/// Wait for the PTY reader to finish draining, stopping it if a lingering
/// process keeps the slave side open after the child has gone.
struct ReaderTask {
    done: tokio::sync::oneshot::Receiver<()>,
}

async fn collect_output(
    mut reader: ReaderTask,
    stop: Arc<AtomicBool>,
    output: Arc<Mutex<Vec<u8>>>,
) -> Vec<u8> {
    if tokio::time::timeout(READER_GRACE, &mut reader.done)
        .await
        .is_err()
    {
        stop.store(true, Ordering::Relaxed);
        let _ = tokio::time::timeout(READER_STOP_GRACE, &mut reader.done).await;
    }
    let mut guard = output
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::take(&mut *guard)
}

/// Release the PTY master's handles after the child is gone.
///
/// On Windows the `ConPtyMasterPty` owns the `HPCON`; while it stays alive the
/// output pipe never reaches EOF and the blocking `read()` in the reader task
/// would keep a Tokio blocking-pool thread stuck forever. Dropping the master
/// closes the pseudo console so the reader observes EOF. On Unix the reader
/// polls the borrowed raw descriptor and the master must stay alive instead.
#[cfg(windows)]
fn close_master(master: &mut Option<Box<dyn MasterPty + Send>>) {
    let _ = master.take();
}

#[cfg(not(windows))]
fn close_master(master: &mut Option<Box<dyn MasterPty + Send>>) {
    let _ = master.as_ref();
}

/// Spawn the blocking PTY reader on an owned OS thread.
///
/// This deliberately does **not** use `tokio::task::spawn_blocking`: a Windows
/// ConPTY read can stay blocked after the child is gone (depending on driver
/// and console-host timing), and a stuck Tokio blocking-pool task makes
/// `Runtime::drop` wait forever when the CLI exits. An owned detached thread
/// cannot hold up runtime shutdown; `ReaderTask::done` lets the async caller
/// stop waiting after the bounded grace period either way.
fn spawn_reader(
    master: &dyn MasterPty,
    output: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
) -> ReaderTask {
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    #[cfg(unix)]
    {
        if let Some(fd) = master.as_raw_fd() {
            let _ = std::thread::Builder::new()
                .name("opencode-pty-reader".to_owned())
                .spawn(move || {
                    read_pty_unix(fd, &output, &stop);
                    let _ = done_tx.send(());
                });
            return ReaderTask { done: done_rx };
        }
    }
    let reader = match master.try_clone_reader() {
        Ok(reader) => reader,
        Err(_) => {
            let _ = done_tx.send(());
            return ReaderTask { done: done_rx };
        }
    };
    let _ = std::thread::Builder::new()
        .name("opencode-pty-reader".to_owned())
        .spawn(move || {
            read_pty_blocking(reader, &output, &stop);
            let _ = done_tx.send(());
        });
    ReaderTask { done: done_rx }
}

/// Append bytes to the shared output buffer.
fn append_output(output: &Mutex<Vec<u8>>, bytes: &[u8]) {
    let mut guard = output
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let marker = BASH_TRUNCATION_MARKER.as_bytes();
    let content_limit = MAX_BASH_OUTPUT_BYTES.saturating_sub(marker.len());
    if guard.len() >= content_limit {
        if guard.len() < MAX_BASH_OUTPUT_BYTES {
            guard.extend_from_slice(marker);
        }
        return;
    }
    let remaining = content_limit - guard.len();
    if bytes.len() <= remaining {
        guard.extend_from_slice(bytes);
    } else {
        guard.extend_from_slice(&bytes[..remaining]);
        guard.extend_from_slice(marker);
    }
}

/// Whether the raw collected PTY output hit [`MAX_BASH_OUTPUT_BYTES`].
fn output_was_truncated(raw: &[u8]) -> bool {
    raw.len() >= MAX_BASH_OUTPUT_BYTES && raw.ends_with(BASH_TRUNCATION_MARKER.as_bytes())
}

/// Blocking `Read` fallback used when the master descriptor is unavailable
/// (and on Windows, where `as_raw_fd` does not exist). The stop flag is
/// checked between reads; a read already blocked is released by EOF once the
/// child (or its Job Object) is gone.
fn read_pty_blocking(mut reader: Box<dyn Read + Send>, output: &Mutex<Vec<u8>>, stop: &AtomicBool) {
    let mut buffer = [0_u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => append_output(output, &buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Unix PTY reader that polls the master descriptor so it can observe the
/// `stop` flag even when a background process keeps the slave side open.
#[cfg(unix)]
fn read_pty_unix(fd: libc::c_int, output: &Mutex<Vec<u8>>, stop: &AtomicBool) {
    let mut buffer = [0_u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let mut descriptor = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `descriptor` is a valid `pollfd` for the duration of the call.
        let ready = unsafe { libc::poll(&mut descriptor, 1, READER_POLL_MS) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if ready == 0 {
            continue;
        }
        let events = descriptor.revents;
        if events & libc::POLLNVAL != 0 {
            break;
        }
        if events & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
            continue;
        }
        // SAFETY: `buffer` is valid for writes of `buffer.len()` bytes and `fd`
        // is the live PTY master descriptor owned by the reader task.
        let count = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if count > 0 {
            append_output(output, &buffer[..count as usize]);
        } else if count == 0 {
            break;
        } else if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        } else {
            // EIO on a PTY master means the slave side has been closed.
            break;
        }
    }
}

/// Handle used to terminate the child's whole process group or job.
#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
struct ProcessTree {
    process_group: libc::pid_t,
}

#[cfg(unix)]
impl ProcessTree {
    /// Capture the child's process group. `portable-pty` spawns the child with
    /// `setsid()`, so its PID is also its process-group and session ID.
    fn from_child(child: &dyn Child) -> Option<Self> {
        let pid = child.process_id()?;
        let process_group = libc::pid_t::try_from(pid).ok()?;
        if process_group <= 0 {
            return None;
        }
        Some(Self { process_group })
    }

    /// Kill every process in the child's process group.
    fn kill(&self) {
        // SAFETY: `process_group` is the positive process-group id of the
        // child spawned into its own session; `killpg` only sends a signal.
        let _ = unsafe { libc::killpg(self.process_group, libc::SIGKILL) };
    }
}

/// Windows Job Object wrapper shared with its `ProcessTree` handle.
#[cfg(windows)]
struct JobHandle(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a Job Object handle is a kernel handle that may be used from any
// thread until it is closed.
#[cfg(windows)]
unsafe impl Send for JobHandle {}
#[cfg(windows)]
unsafe impl Sync for JobHandle {}

#[cfg(windows)]
impl Drop for JobHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a live handle owned by this wrapper.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

/// Handle used to terminate the child's whole job tree on Windows.
#[cfg(windows)]
#[derive(Clone)]
struct ProcessTree {
    job: Arc<JobHandle>,
}

#[cfg(windows)]
impl ProcessTree {
    /// Create a Job Object with `KILL_ON_JOB_CLOSE`, assign the spawned child
    /// to it, and return a handle that terminates the whole job.
    fn from_child(child: &dyn Child) -> Option<Self> {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        let process = child.as_raw_handle()? as HANDLE;
        // SAFETY: null attributes/name request an unnamed job object; the
        // returned handle is owned by `JobHandle`.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        let job = JobHandle(job);
        let mut information = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        information.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `information` is a valid `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`
        // for the duration of the call and matches the requested info class.
        let configured = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&information as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            return None;
        }
        // SAFETY: both handles are live and owned by `job`/`child`.
        let assigned = unsafe { AssignProcessToJobObject(job.0, process) };
        if assigned == 0 {
            return None;
        }
        Some(Self { job: Arc::new(job) })
    }

    /// Terminate every process assigned to the job.
    fn kill(&self) {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;

        // SAFETY: `self.job.0` is a live job handle owned by the Arc.
        let _ = unsafe { TerminateJobObject(self.job.0, 1) };
    }
}

/// Kills the child's process tree when dropped unless disarmed after a clean
/// reap, so a dropped `execute` future cannot leak the shell.
struct TreeGuard {
    tree: Option<ProcessTree>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    armed: bool,
}

impl TreeGuard {
    fn new(tree: Option<ProcessTree>, killer: Box<dyn ChildKiller + Send + Sync>) -> Self {
        Self {
            tree,
            killer,
            armed: true,
        }
    }

    /// Signal the whole process tree and keep the guard armed until the child
    /// has been reaped.
    fn kill(&mut self) {
        match &self.tree {
            Some(tree) => tree.kill(),
            None => {
                let _ = self.killer.kill();
            }
        }
    }

    /// Disarm the guard once the child has exited and been reaped.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if self.armed {
            self.kill();
        }
    }
}
