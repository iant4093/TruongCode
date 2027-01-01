//! PTY-backed shell tool (owned by T1.B3).
//!
//! [`BashTool`] normally executes a shell command in an in-process pseudo
//! terminal created with `portable-pty`. Windows cmd commands whose quoting
//! the PTY transport would alter use a merged output pipe. On Unix the shell is a session and
//! process-group leader (`setsid`), so a timeout or cancellation kills the
//! entire process group. On Windows the child is assigned to a Job Object and
//! the job is terminated instead.
//!
//! Output is drained concurrently with waiting for the child so a full PTY
//! buffer can never deadlock the command. The collected output is capped at
//! [`MAX_BASH_OUTPUT_BYTES`] with a truncation marker so a verbose command
//! cannot exhaust memory; the agent layer then applies its own LLM-bound cap.
//! Before returning, CR/CRLF line endings are normalized to LF, ANSI escape
//! sequences are stripped with a bounded VTE parser, and exactly one
//! `Exit code: <n>` line is appended.
//!
//! An explicit `yield_ms` opts into the noninteractive pipe supervisor.
//! Commands keep the foreground deadline even if the initial wait expires
//! and the tool hands a running shell ID back to the caller. An explicit
//! user handoff transfers the same process to the background. It keeps
//! explicit deadlines but releases the implicit foreground wait limit.
//!
//! The `workdir` is confined to the workspace, the permission target includes
//! an explicit or session-selected workdir, and provider API-key environment variables are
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

mod capture;
#[path = "shell.rs"]
mod shell;
mod supervision;

use supervision::{Capture, Foreground, Process};

use shell::Shell;
pub(crate) use shell::ShellCommand;
#[cfg(windows)]
pub(crate) use shell::{installed_git_bash, installed_wsl_launcher, trusted_pwsh_alias};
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

use crate::env_secrets::EnvSecretProvider;
use crate::handoff::ForegroundShells;
use crate::path_guard::guard_workspace_path;

tokio::task_local! {
    static FOREGROUND_LAUNCH: Box<dyn Fn() + Send + Sync>;
    static FOREGROUND_ACCESS: Box<dyn Fn() -> bool + Send + Sync>;
    static DISPLAY_VALUES: std::cell::RefCell<Vec<String>>;
}

/// Build the exact target shared by the tool and the final local approval
/// check. The logical path must already have passed the workspace guard.
pub fn permission_target(command: &str, selected_dir: Option<&Path>) -> String {
    match selected_dir {
        Some(path) => format!(
            "{command}\n[workdir: {}]",
            opencode_core::normalize_path(path)
        ),
        None => command.to_owned(),
    }
}

/// Observe a foreground shell spawn through the normal tool registry and
/// permission checks. The hook is scoped to this future, so concurrent
/// commands cannot signal each other's observers. It runs synchronously
/// before the first post-spawn await, including for short-lived children.
pub async fn with_foreground_launch<F: std::future::Future>(
    execute: F,
    started: impl Fn() + Send + Sync + 'static,
) -> F::Output {
    FOREGROUND_LAUNCH.scope(Box::new(started), execute).await
}

/// Bind an interactive foreground command to its reviewed chat and policy.
/// A prompt can outlive the caller's tab, and terminal allocation can yield
/// after approval. Both boundaries need a check on the original owner.
pub async fn with_checked_foreground_launch<F: std::future::Future>(
    execute: F,
    current: impl Fn() -> bool + Send + Sync + 'static,
    started: impl Fn() + Send + Sync + 'static,
) -> F::Output {
    FOREGROUND_ACCESS
        .scope(Box::new(current), with_foreground_launch(execute, started))
        .await
}

/// Mask literal shell secrets in the local user's final presentation.
/// Keep both the pre-approval set and the exact values injected by this
/// invocation. The store can change again before the child exits, and
/// stripping terminal controls can rejoin a value. Never attach the
/// values to a tool, an event, a log entry or the result metadata.
pub async fn with_local_display(
    execute: impl std::future::Future<Output = Result<ToolOutput, ToolError>>,
    submitted: Vec<String>,
    sanitize: fn(&str) -> String,
) -> Result<ToolOutput, ToolError> {
    DISPLAY_VALUES
        .scope(std::cell::RefCell::new(submitted), async move {
            let mut output = execute.await?;
            let mut values = DISPLAY_VALUES.with(std::cell::RefCell::take);
            // Match what the user can see, even for a tab or control in a
            // stored value. Preserve each original literal as well.
            let cleaned: Vec<_> = values
                .iter()
                .filter(|value| value.chars().any(char::is_control))
                .map(|value| sanitize(value))
                .collect();
            values.extend(cleaned);
            let shown = sanitize(&output.content);
            output.content = if values.is_empty() {
                shown
            } else {
                Redactor::redact_literals(&shown, values)
            };
            Ok(output)
        })
        .await
}

fn check_foreground_launch(cancel: &CancellationToken) -> Result<(), ToolError> {
    let current = FOREGROUND_ACCESS.try_with(|current| current());
    if cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    if matches!(current, Ok(false)) {
        return Err(ToolError::PermissionDenied {
            action: PermissionAction::Shell,
            target: "Local shell context changed before launch".into(),
        });
    }
    Ok(())
}

/// Recheck the physical directory and cancellation after potentially slow
/// environment resolution, terminal allocation and command setup. Model
/// launches have no host callback but share the same final stop boundary.
pub(crate) fn check_spawn(cancel: &CancellationToken, workdir: &Path) -> Result<(), ToolError> {
    check_foreground_launch(cancel)?;
    if !workdir.is_dir() || workdir.canonicalize().as_deref().ok() != Some(workdir) {
        return Err(ToolError::InvalidInput(
            "Shell working directory changed before launch.".into(),
        ));
    }
    if cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    Ok(())
}

fn foreground_started() {
    let _ = FOREGROUND_LAUNCH.try_with(|started| started());
}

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
/// Once this fills, preserve the beginning and roll the end forward. The
/// resulting partial capture is labelled before the agent applies its limit.
pub const MAX_BASH_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// Shell command tool backed by an in-process PTY.
///
/// T90: the tool optionally carries a full-log root for background shells
/// (`<state_root>/opencode-rs/background-shells`). [`BashTool::new`] writes no
/// full logs (existing direct callers/tests keep the T81 behavior);
/// [`BashTool::with_log_root`] enables private per-shell log files, which the
/// shared runtime always does with the resolved state root.
#[derive(Debug, Clone)]
pub struct BashTool {
    shell: Result<Shell, String>,
    log_root: Option<PathBuf>,
    secrets: Option<Arc<dyn EnvSecretProvider>>,
    handoffs: Option<ForegroundShells>,
}

impl Default for BashTool {
    fn default() -> Self {
        Self {
            shell: Shell::from_environment(),
            log_root: None,
            secrets: None,
            handoffs: None,
        }
    }
}

impl BashTool {
    /// Create the `bash` tool. A trusted `TRUONGCODE_SHELL` process preference
    /// selects an installed system interpreter when the tool is built.
    pub fn new() -> Self {
        Self::default()
    }

    /// T90: create the `bash` tool with full background-shell logs written
    /// under `log_root` (normally `<state_root>/opencode-rs/background-shells`).
    pub fn with_log_root(log_root: impl Into<PathBuf>) -> Self {
        Self {
            log_root: Some(log_root.into()),
            ..Self::default()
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

    /// Allow the host to move currently running model commands to the
    /// background. Direct user shell commands retain their original owner.
    pub fn with_handoffs(mut self, handoffs: ForegroundShells) -> Self {
        self.handoffs = Some(handoffs);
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
    fn output_redactor(&self, injected: &[String]) -> Result<Redactor, ToolError> {
        match &self.secrets {
            None => Ok(Redactor::new(injected)),
            Some(provider) => provider.output_redactor(injected).map_err(|error| {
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
    #[serde(default, alias = "timeout")]
    timeout_ms: Option<u64>,
    #[serde(default, alias = "cwd")]
    workdir: Option<String>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    yield_ms: Option<u64>,
}

impl BashArgs {
    fn parse(args: Value) -> Result<Self, ToolError> {
        if args.get("shell").is_some() {
            return Err(ToolError::InvalidArguments(
                "The shell is selected by the application. Omit shell and use the advertised command syntax.".into(),
            ));
        }
        // Models sometimes carry over "cwd" from another shell schema.
        // Never silently run in the session directory when one was requested.
        if let Some(cwd) = args.get("cwd") {
            if args.get("workdir").is_some()
                || cwd.as_str().is_none_or(|path| path.trim().is_empty())
            {
                return Err(ToolError::InvalidArguments(
                    "Specify a single nonempty working directory using workdir.".into(),
                ));
            }
        }
        // A provider may include descriptive metadata. Reject known execution
        // options from other schemas rather than quietly dropping their intent.
        let fields = args.as_object().ok_or_else(|| {
            ToolError::InvalidArguments("Pass an object containing command as a string.".into())
        })?;
        for (key, value) in fields {
            let message = match key.as_str() {
                "working_directory" | "workingDirectory" | "work_dir" | "workDir" | "directory" => {
                    "Use workdir for the working directory."
                }
                "run_in_background" | "runInBackground" => {
                    "Use background with the JSON boolean true or false."
                }
                "yield_time_ms" | "yieldTimeMs" | "yieldMs" => {
                    "Use yield_ms for the time to wait before returning a running command."
                }
                "timeoutMs" | "timeout_seconds" | "timeoutSeconds" => {
                    "Use timeout_ms for the total timeout in milliseconds."
                }
                // Keep untrusted argument values out of type diagnostics.
                "command" if !value.is_string() => "Pass command as a string.",
                "background" if !value.is_boolean() => {
                    "Pass background as the JSON boolean true or false, without quotes."
                }
                "workdir" if !value.is_null() && !value.is_string() => {
                    "Pass workdir as a directory path string."
                }
                "timeout" | "timeout_ms" if !value.is_null() && !value.is_u64() => {
                    "Pass timeout_ms as a positive integer in milliseconds."
                }
                "yield_ms" if !value.is_null() && !value.is_u64() => {
                    "Pass yield_ms as a positive integer in milliseconds."
                }
                _ => continue,
            };
            return Err(ToolError::InvalidArguments(message.into()));
        }
        serde_json::from_value(args).map_err(|error| ToolError::InvalidArguments(error.to_string()))
    }
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn definition(&self) -> ToolDefinition {
        let command_description = match &self.shell {
            Ok(shell) => format!("{} command string to execute.", shell.syntax),
            Err(error) => format!("Shell unavailable. {error}"),
        };
        ToolDefinition::new(
            "bash",
            "Execute a shell command. Foreground (the default) waits for completion, returns \
             combined stdout/stderr with ANSI escapes stripped followed by the exit code, and is \
             killed together with its process group on timeout or cancellation. Set `background: true` \
             to start a long-running command (dev server, watcher, slow build) and return immediately \
             with a shell id and PID: it can outlive a primary chat turn and has no \
             timeout unless `timeout_ms` is given, keeps only the last 64 KiB of output in memory, \
             and is managed with `bash_output` (read the output tail), `bash_wait` (block until exit) \
             and `bash_kill` (stop the process group). You are notified automatically when a \
             background shell exits; do not poll for it. Use `yield_ms` for a noninteractive command \
             that might take a while. It returns its result inline if it finishes within that window, \
             otherwise you get the running shell ID. The total timeout still applies from launch. \
             Subagent shells stop when the worker returns. Collect their results first. \
             The OPENCODE_SESSION_ID environment variable identifies the current session.",
            json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": command_description
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Timeout in milliseconds before the command's process tree is killed. Foreground default 120000. With background: true there is no timeout unless this is given; an explicit background timeout stops the shell and records status timed_out."
                    },
                    "yield_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": crate::background::MAX_WAIT_TIMEOUT_MS,
                        "description": "Wait this many milliseconds before returning an unfinished job in the background. Uses pipes and closed stdin from launch. Omit background or set it to false. Use a shorter wait than timeout_ms (default total 120000, maximum 86400000)."
                    },
                    "workdir": {
                        "type": "string",
                        "description": "Working directory for the command. Relative paths resolve against the session working directory."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Run the command in the background and return immediately with a shell id, PID and status running (useful for dev servers and long-running builds). Default false (foreground: wait for exit). You will be notified when the background shell exits; use bash_output to read its output tail, bash_wait to block for the final result, or bash_kill to stop it. Stop temporary jobs you started once the task no longer needs them. Only a primary chat can leave requested services running. In subagents, collect results before returning. Do not poll or sleep while waiting."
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
        let args = BashArgs::parse(args)?;

        ctx.ensure_writable()?;
        let shell = self
            .shell
            .as_ref()
            .map_err(|error| ToolError::InvalidInput(error.clone()))?;
        shell.check(&ctx.workspace_root)?;
        if args.command.contains('\0') {
            return Err(ToolError::InvalidInput(
                "Shell commands cannot contain NUL.".into(),
            ));
        }

        if args.timeout_ms == Some(0) {
            return Err(ToolError::InvalidInput(
                "timeout_ms must be greater than 0".to_owned(),
            ));
        }
        let timeout_ms = args.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
        if let Some(window) = args.yield_ms {
            crate::background::yield_command::validate(window, timeout_ms, args.background)?;
        }

        // Resolve and confine the workdir before asking for permission: the
        // canonical target is what the child will run in, and the permission
        // target includes an explicitly requested workdir so the user can see
        // where an approved command will run.
        let requested_directory = args.workdir.as_deref().unwrap_or(".");
        let guarded_workdir = guard_workspace_path(ctx, requested_directory)?;
        let workdir = guarded_workdir.canonical;
        if !workdir.is_dir() {
            return Err(ToolError::InvalidInput(format!(
                "workdir is not a directory: {}",
                workdir.display()
            )));
        }
        let permission_target = permission_target(
            &args.command,
            (args.workdir.is_some() || ctx.working_dir != ctx.workspace_root)
                .then_some(guarded_workdir.logical.as_path()),
        );
        ctx.check_permission(PermissionAction::Shell, permission_target)
            .await?;
        check_foreground_launch(&ctx.cancel)?;

        // Hold the directory through execution or transfer to a registered
        // shell. Revalidate after acquiring it in case a removal just ended.
        let _workdir = opencode_core::background_shells::BackgroundShells::global()
            .claim_workdir(&workdir)
            .ok_or_else(|| ToolError::InvalidInput("This worktree is being removed.".into()))?;
        // The working directory may have been replaced while the user
        // reviewed approval. Never launch a command in a different location.
        if guard_workspace_path(ctx, requested_directory)?.canonical != workdir || !workdir.is_dir()
        {
            return Err(ToolError::InvalidInput(
                "Shell working directory changed during approval.".into(),
            ));
        }

        // Reserve capacity before startup work. A failed launch must not
        // evict a completed job, and a concurrent handoff cannot take its slot.
        let start = if args.background || args.yield_ms.is_some() {
            Some(
                opencode_core::background_shells::BackgroundShells::global()
                    .reserve_start(ctx.session_id, &ctx.workspace_root)
                    .map_err(|error| ToolError::Other(error.to_string()))?,
            )
        } else {
            None
        };
        // T107: resolve the env secrets for this workspace at spawn time so a
        // secret added or rotated in Settings → Secrets applies to the next
        // command without rebuilding the runtime.
        let mut secrets = self.resolve_secrets()?;
        // Redact the union of the values about to be injected and every value
        // the store reports for this workspace. The union keeps a concurrent
        // rotation/removal between the two reads from leaving the injected
        // (possibly stale) value unredacted.
        let injected: Vec<String> = secrets.values().cloned().collect();
        let redactor = self.output_redactor(&injected)?;
        let _ = DISPLAY_VALUES.try_with(|values| values.borrow_mut().extend(injected));

        // Supply the real session to both PTY and piped children. Do this
        // after redactor construction so ordinary session IDs remain visible.
        #[cfg(windows)]
        secrets.retain(|name, _| !name.eq_ignore_ascii_case("OPENCODE_SESSION_ID"));
        secrets.insert("OPENCODE_SESSION_ID".into(), ctx.session_id.to_string());
        let command = shell.command(&args.command);
        // Only model calls can be moved. Direct ! commands install this
        // task-local observer and keep their original undo/cancellation path.
        let handoffs = self
            .handoffs
            .as_ref()
            .filter(|_| FOREGROUND_LAUNCH.try_with(|_| ()).is_err());
        if let Some(start) = start {
            // Only explicit background launches have no default deadline.
            // A yield changes who is waiting, never the command's lifetime.
            let background_timeout = if args.background {
                args.timeout_ms
                    .map(|ms| ms.min(crate::background::MAX_BACKGROUND_TIMEOUT_MS))
            } else {
                Some(timeout_ms)
            };
            let (entry, spawned, exited) = crate::background::spawn_background(
                &command,
                &workdir,
                ctx,
                start,
                background_timeout,
                self.background_log_root(),
                crate::background::ShellSecrets {
                    env: &secrets,
                    redactor: &redactor,
                },
            )
            .await?;
            return match args.yield_ms {
                Some(window) => {
                    crate::background::yield_command::wait(
                        entry, spawned, window, ctx, handoffs, exited,
                    )
                    .await
                }
                None => Ok(spawned),
            };
        }

        run_command(
            &command,
            &secrets,
            Foreground {
                ctx,
                workdir: &workdir,
                command: command.original,
                timeout_ms: args.timeout_ms,
                handoffs,
                log_root: self.background_log_root(),
                redactor: &redactor,
            },
        )
        .await
    }
}

/// Some PTY backends return an opaque string for resource pressure (e.g.
/// macOS openpty code -6). Retry only allocation, before there is a child.
/// Never retry a spawn or a command, even when the failure looks temporary.
async fn allocate_terminal<T, E: std::fmt::Display>(
    cancel: &CancellationToken,
    timeout_ms: u64,
    mut open: impl FnMut() -> Result<T, E>,
) -> Result<T, ToolError> {
    let started = tokio::time::Instant::now();
    let mut delays = [10, 40].into_iter().map(Duration::from_millis);
    loop {
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let error = match open() {
            Ok(terminal) => return Ok(terminal),
            Err(error) => error,
        };
        let Some(delay) = delays
            .next()
            .filter(|delay| started.elapsed() + *delay < Duration::from_millis(timeout_ms))
        else {
            return Err(ToolError::Io(format!("failed to open pty: {error}")));
        };
        tokio::select! {
            _ = cancel.cancelled() => return Err(ToolError::Cancelled),
            () = tokio::time::sleep(delay) => {}
        }
    }
}

/// cmd.exe reads the literal text after /C. portable-pty quotes arguments for
/// the CRT, which inserts backslashes before embedded quotes and can double
/// trailing backslashes. For these commands use raw_arg, merging both streams
/// into one pipe to preserve write order. Keep the same cap and cancellation.
#[cfg(windows)]
async fn run_raw_command(
    command: &ShellCommand<'_>,
    env: &BTreeMap<String, String>,
    foreground: Foreground<'_>,
) -> Result<ToolOutput, ToolError> {
    use std::process::Stdio;

    let workdir = windows_shell_directory(foreground.workdir)
        .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
    command.shell.check(&foreground.ctx.workspace_root)?;
    let mut builder = crate::background::pipe_command(command, &workdir, env);
    let io_error = |error: std::io::Error| ToolError::Io(error.to_string());
    let (reader, writer) = std::io::pipe().map_err(io_error)?;
    builder.stdout(Stdio::from(writer.try_clone().map_err(io_error)?));
    builder.stderr(Stdio::from(writer));
    check_spawn(&foreground.ctx.cancel, foreground.workdir)?;
    let mut child = builder.spawn().map_err(io_error)?;
    drop(builder); // Release our copies of the writers so the reader observes EOF.
    let mut job = child.raw_handle().and_then(ProcessTree::from_handle);
    foreground_started();
    let pid = child
        .id()
        .filter(|_| job.is_some() && matches!(child.try_wait(), Ok(None)));
    let output = foreground.capture(pid);
    let stop = Arc::new(AtomicBool::new(false));
    let sink = Arc::clone(&output);
    let reader_stop = Arc::clone(&stop);
    let done = start_pipe_reader(&mut child, &mut job, &stop, |done_tx| {
        std::thread::Builder::new()
            .name("opencode-pipe-reader".into())
            .spawn(move || {
                read_pty_blocking(Box::new(reader), &sink, &reader_stop);
                let _ = done_tx.send(());
            })
            .map(drop)
    })
    .await?;
    foreground
        .run(
            Process::Pipe {
                child: Box::new(child),
                job,
            },
            ReaderTask {
                done,
                output,
                stop,
                master: None,
            },
            CancellationToken::new(),
        )
        .await
}

/// A quoted cmd command already owns a child when its reader starts. If
/// either the job or reader failed, finish teardown before reporting it.
#[cfg(any(windows, test))]
async fn start_pipe_reader(
    child: &mut tokio::process::Child,
    job: &mut Option<ProcessTree>,
    stop: &AtomicBool,
    spawn: impl FnOnce(tokio::sync::oneshot::Sender<()>) -> std::io::Result<()>,
) -> Result<tokio::sync::oneshot::Receiver<()>, ToolError> {
    let supervised = job.is_some() || matches!(child.try_wait(), Ok(Some(_)));
    if !supervised {
        // Stop an unassigned process immediately, before starting the drain.
        let _ = child.start_kill();
    }
    let (done_tx, mut done) = tokio::sync::oneshot::channel();
    let error = match spawn(done_tx) {
        Ok(()) if supervised => return Ok(done),
        Ok(()) => ToolError::Io("failed to supervise the shell's Windows job".into()),
        Err(error) => ToolError::Io(error.to_string()),
    };

    // A rejected spawn dropped the only read handle. A running reader
    // drains through EOF once the job has released both merged writers.
    if let Some(job) = job.take() {
        job.kill();
        let _ = child.start_kill();
    }
    let _ = tokio::time::timeout(REAP_GRACE, child.wait()).await;
    drain_reader(&mut done, stop).await;
    Err(error)
}

/// Open a PTY, spawn the shell, and supervise the child until exit, timeout,
/// or cancellation.
async fn run_command(
    command: &ShellCommand<'_>,
    env: &BTreeMap<String, String>,
    foreground: Foreground<'_>,
) -> Result<ToolOutput, ToolError> {
    #[cfg(windows)]
    if command.shell.cmd() && (command.original.contains('"') || command.original.ends_with('\\')) {
        return run_raw_command(command, env, foreground).await;
    }
    let cancel = &foreground.ctx.cancel;
    let workdir = foreground.workdir;
    let pair = allocate_terminal(cancel, foreground.timeout(), || {
        native_pty_system().openpty(PtySize {
            rows: PTY_ROWS,
            cols: PTY_COLS,
            pixel_width: 0,
            pixel_height: 0,
        })
    })
    .await?;
    let PtyPair { slave, master } = pair;
    #[cfg(windows)]
    let workdir = &windows_shell_directory(workdir)
        .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
    command.shell.check(&foreground.ctx.workspace_root)?;
    let builder = shell_command(command, workdir, env);
    check_spawn(cancel, foreground.workdir)?;
    let mut child = slave
        .spawn_command(builder)
        .map_err(|error| ToolError::Io(format!("failed to spawn shell: {error}")))?;
    // Close this process's copy of the slave side so the reader observes EOF
    // once the shell and every process attached to the terminal have exited.
    drop(slave);

    // Arm the tree before any fallible terminal handshake. A failed write
    // must not leave a process waiting indefinitely for the cursor report.
    let mut guard = TreeGuard::new(
        ProcessTree::from_child(child.as_ref()),
        child.clone_killer(),
    );
    foreground_started();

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
    let (master, _pty_writer) = guard.setup(child.as_mut(), master, |master| {
        let mut writer = master
            .take_writer()
            .map_err(|error| ToolError::Io(format!("failed to take PTY writer: {error}")))?;
        writer.write_all(b"\x1b[1;1R").map_err(|error| {
            ToolError::Io(format!("failed to answer ConPTY cursor query: {error}"))
        })?;
        writer.flush().map_err(|error| {
            ToolError::Io(format!("failed to flush ConPTY cursor reply: {error}"))
        })?;
        Ok(writer)
    })?;

    let pid = child
        .process_id()
        .filter(|_| guard.tree.is_some() && matches!(child.try_wait(), Ok(None)));
    let output = foreground.capture(pid);
    let stop = Arc::new(AtomicBool::new(false));
    let (master, done) = guard.setup(child.as_mut(), master, |master| {
        spawn_reader(master.as_ref(), Arc::clone(&output), Arc::clone(&stop))
    })?;
    let exited = CancellationToken::new();
    let reaped = exited.clone();
    let waiter = tokio::task::spawn_blocking(move || {
        let status = child.wait();
        reaped.cancel();
        status
    });

    foreground
        .run(
            Process::Pty {
                guard,
                waiter,
                #[cfg(windows)]
                _writer: _pty_writer,
            },
            ReaderTask {
                done,
                output,
                stop,
                master: Some(master),
            },
            exited,
        )
        .await
}

/// Build the platform shell invocation for `command` in `workdir`.
///
/// Filter inherited variables before injecting explicit per-workspace values.
fn shell_command(
    command: &ShellCommand<'_>,
    workdir: &Path,
    env: &BTreeMap<String, String>,
) -> CommandBuilder {
    let mut builder = CommandBuilder::new(&command.shell.program);
    builder.args(command.shell.flags);
    builder.arg(command.argument.as_ref());
    builder.cwd(workdir);
    scrub_inherited_pty_env(&mut builder);
    inject_env(&mut builder, env);
    builder
}

/// Convert a canonical Windows drive path to a spelling accepted by cmd.
/// UNC working directories make cmd silently run in the Windows directory.
/// Verify the normal spelling still resolves to the identical physical path.
#[cfg(windows)]
pub fn windows_shell_directory(workdir: &Path) -> std::io::Result<PathBuf> {
    use std::path::{Component, Prefix};
    let mut components = workdir.components();
    let directory = match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(letter) => {
                let mut path = PathBuf::from(format!("{}:\\", char::from(letter)));
                for component in components {
                    if let Component::Normal(part) = component {
                        path.push(part);
                    }
                }
                Some(path)
            }
            Prefix::Disk(_) if workdir.is_absolute() => Some(workdir.to_owned()),
            _ => None,
        },
        _ => None,
    }
    .ok_or_else(|| std::io::Error::other("cmd.exe requires a local drive working directory"))?;
    if directory != workdir && directory.canonicalize()? != workdir {
        return Err(std::io::Error::other(
            "shell working directory changed before launch",
        ));
    }
    Ok(directory)
}

/// T107: set the resolved env-secret values on a foreground PTY shell after
/// provider API-key scrubbing (so a user-defined `*_API_KEY` is injected only
/// because the user explicitly stored it as a secret).
fn inject_env(builder: &mut CommandBuilder, env: &BTreeMap<String, String>) {
    for (name, value) in env {
        if !is_history_selector(name) {
            builder.env(name, value);
        }
    }
}

/// This selector belongs to the host, even when a workspace secret or
/// formatter setting uses the same spelling with a different case.
pub(crate) fn is_history_selector(name: &str) -> bool {
    name.eq_ignore_ascii_case("OPENCODE_RS_DB")
}

/// Filter the inherited environment of a workbench or tool PTY before
/// applying any explicit user settings.
pub fn scrub_inherited_pty_env(builder: &mut CommandBuilder) {
    // A shell running inside TruongCode isn't connected to the outer VTE
    // emulator. Direct removal also handles non-UTF-8 and registry values.
    builder.env_remove("VTE_VERSION");
    builder.env_remove("OPENCODE_RS_DB");
    scrub_provider_env(builder);
}

/// Remove provider API-key variables from the child shell's inherited
/// environment so an approved command cannot read keys exported only for the
/// agent process. Other environment variables (`PATH`, `HOME`, locale, ...)
/// keep being inherited.
pub fn scrub_provider_env(builder: &mut CommandBuilder) {
    // portable-pty also imports registry variables on Windows, including
    // variables deliberately absent from our own process environment.
    let keys: Vec<_> = builder
        .iter_full_env_as_str()
        .filter(|(name, _)| {
            is_history_selector(name) || (cfg!(windows) && is_provider_api_key(name))
        })
        .map(|(name, _)| name.to_owned())
        .collect();
    for name in keys {
        builder.env_remove(name);
    }
    for (name, _value) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if is_provider_api_key(&text) || is_history_selector(&text) {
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
    name.ends_with("_API_KEY") || (cfg!(windows) && name.to_ascii_uppercase().ends_with("_API_KEY"))
}

// portable-pty supplies a placeholder exit code when the OS reports a
// signal. It is not a normal exit, even when the placeholder happens to
// match a common status like 1. Leave numeric shell exits (including 143)
// alone and keep any platform-specific signal description out of the transcript.
fn foreground_output(
    raw: capture::Output,
    status: portable_pty::ExitStatus,
    redactor: &Redactor,
) -> Result<ToolOutput, ToolError> {
    if status.signal().is_some() {
        return Err(ToolError::Other(with_partial_output(
            "Shell command terminated by a signal".to_owned(),
            raw,
            redactor,
        )));
    }
    Ok(tool_output(raw, status.exit_code(), redactor))
}

/// Format the tool output: decoded command output plus one exit-code line.
fn tool_output(raw: capture::Output, exit_code: u32, redactor: &Redactor) -> ToolOutput {
    let (mut content, truncated) = raw.render(redactor);
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&format!("Exit code: {exit_code}\n"));
    ToolOutput {
        content,
        diff: None,
        metadata: json!({ "exit_code": exit_code }),
        truncated,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

/// Build the timeout error message, including any partial output collected
/// before the process tree was killed.
fn timeout_message(timeout_ms: u64, raw: capture::Output, redactor: &Redactor) -> String {
    with_partial_output(
        format!("command timed out after {timeout_ms} ms"),
        raw,
        redactor,
    )
}

fn with_partial_output(mut message: String, raw: capture::Output, redactor: &Redactor) -> String {
    let (partial, _) = raw.render(redactor);
    let trimmed = partial.trim_end();
    if !trimmed.is_empty() {
        message.push_str("; partial output:\n");
        message.push_str(trimmed);
    }
    message
}

/// Convert raw PTY bytes into LLM-friendly text.
///
/// The bytes are decoded lossily as UTF-8, CR/CRLF line endings are normalized
/// to LF, and ANSI escape sequences are removed with a bounded VTE parser.
pub(crate) fn decode_output(bytes: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(bytes);
    let normalized = normalize_newlines(&decoded);
    strip_ansi(&normalized)
}

/// Preserve tabs in visible text. A tab can also occur inside a terminal
/// title, hyperlink or other control string. Restarting the parser at each
/// tab would expose the remaining payload of that string to the model.
fn strip_ansi(input: &str) -> String {
    struct Visible(String);

    impl vte::Perform for Visible {
        fn print(&mut self, ch: char) {
            if !ch.is_control() {
                self.0.push(ch);
            }
        }

        fn execute(&mut self, byte: u8) {
            if matches!(byte, b'\t' | b'\n') {
                self.0.push(char::from(byte));
            }
        }
    }

    let mut visible = Visible(String::with_capacity(input.len()));
    vte::Parser::new().advance(&mut visible, input.as_bytes());
    visible.0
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
    stop: Arc<AtomicBool>,
    output: Arc<Mutex<Capture>>,
    // On Unix the master keeps the session alive while the reader drains.
    // On Windows it owns HPCON and must close before the reader sees EOF.
    master: Option<Box<dyn MasterPty + Send>>,
}

async fn drain_reader(done: &mut tokio::sync::oneshot::Receiver<()>, stop: &AtomicBool) {
    if tokio::time::timeout(READER_GRACE, &mut *done)
        .await
        .is_err()
    {
        stop.store(true, Ordering::Relaxed);
        let _ = tokio::time::timeout(READER_STOP_GRACE, done).await;
    }
}

impl ReaderTask {
    async fn collect(mut self) -> capture::Output {
        #[cfg(windows)]
        drop(self.master.take());
        drain_reader(&mut self.done, &self.stop).await;
        self.output
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .finish()
    }
}

impl Drop for ReaderTask {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        drop(self.master.take());
    }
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
    output: Arc<Mutex<Capture>>,
    stop: Arc<AtomicBool>,
) -> Result<tokio::sync::oneshot::Receiver<()>, ToolError> {
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new().name("opencode-pty-reader".to_owned());
    #[cfg(unix)]
    if let Some(fd) = master.as_raw_fd() {
        use std::os::fd::BorrowedFd;
        // SAFETY: the borrowed master owns this descriptor during dup.
        // The reader then owns its copy even if cancellation drops the
        // original master while the reader is still polling.
        let reader = nonblocking_pty_master(unsafe { BorrowedFd::borrow_raw(fd) })?;
        thread.spawn(move || {
            read_pty_unix(reader, &stop, |bytes| {
                output
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .append(bytes);
            });
            let _ = done_tx.send(());
        })?;
        return Ok(done_rx);
    }
    let reader = master
        .try_clone_reader()
        .map_err(|error| ToolError::Io(format!("failed to clone PTY reader: {error}")))?;
    thread.spawn(move || {
        read_pty_blocking(reader, &output, &stop);
        let _ = done_tx.send(());
    })?;
    Ok(done_rx)
}

/// Blocking `Read` fallback used when the master descriptor is unavailable
/// (and on Windows, where `as_raw_fd` does not exist). The stop flag is
/// checked between reads; a read already blocked is released by EOF once the
/// child (or its Job Object) is gone.
fn read_pty_blocking(mut reader: Box<dyn Read + Send>, output: &Mutex<Capture>, stop: &AtomicBool) {
    let mut buffer = [0_u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => output
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .append(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

/// Duplicate a PTY master for stop-aware I/O. Setting nonblocking mode also
/// affects the original and all other duplicates. Callers must handle
/// WouldBlock on both reads and writes, even immediately after a ready poll.
#[cfg(unix)]
pub fn nonblocking_pty_master(
    master: std::os::fd::BorrowedFd<'_>,
) -> std::io::Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::from(master.try_clone_to_owned()?);
    let fd = file.as_raw_fd();
    // SAFETY: file owns fd for both synchronous fcntl calls. F_GETFL
    // takes no argument and F_SETFL takes the current flags plus O_NONBLOCK.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(file)
}

/// Read from the nonblocking master. The slave may flush pending output
/// between poll and read, or stay open long after the shell exits.
#[cfg(unix)]
fn read_pty_unix(
    mut reader: impl Read + std::os::fd::AsRawFd,
    stop: &AtomicBool,
    mut append: impl FnMut(&[u8]),
) {
    let fd = reader.as_raw_fd();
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
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => append(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && events & (libc::POLLHUP | libc::POLLERR) == 0 =>
            {
                continue
            }
            // EIO on a PTY master means the slave side has been closed.
            Err(_) => break,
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

/// Handle used to terminate the child's whole job tree on Windows.
#[cfg(windows)]
#[derive(Clone)]
pub struct ProcessTree(opencode_core::background_shells::WindowsJob);

#[cfg(windows)]
impl ProcessTree {
    /// Assign a live ConPTY child to a private Windows job.
    pub fn from_child(child: &dyn Child) -> Option<Self> {
        Self::from_handle(child.as_raw_handle()?)
    }

    pub(crate) fn from_handle(process: std::os::windows::io::RawHandle) -> Option<Self> {
        if process.is_null() || process == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: callers keep the child alive until this synchronous
        // assignment returns. The job takes no ownership of its handle.
        let handle = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(process) };
        opencode_core::background_shells::WindowsJob::attach(handle).map(Self)
    }

    pub(crate) fn kill(&self) {
        self.0.kill();
    }
}

/// Stop and reap a PTY child when startup fails before the normal waiter
/// takes ownership. The caller must own the only waiter. The callback can
/// signal the process group or job but must never wait on the child.
/// Pass all surviving terminal handles so their lifetime follows the OS.
pub fn abort_pty_startup<H>(
    child: &mut dyn Child,
    grace: Duration,
    handles: H,
    terminate_tree: impl FnOnce(),
) -> Option<portable_pty::ExitStatus> {
    let start = std::time::Instant::now();
    // Closing ConPTY before terminating the child can block on its output.
    #[cfg(windows)]
    let _keep_alive = handles;
    let mut terminate = Some(|| {
        terminate_tree();
        // On macOS an unread prompt can hold a killed process in exit
        // until the last master descriptor closes.
        #[cfg(unix)]
        drop(handles);
    });
    while start.elapsed() < grace {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => {
                // A prior poll may already have reaped a short command. Only
                // signal while the unreaped child still owns its PID.
                if let Some(terminate) = terminate.take() {
                    terminate();
                    let _ = child.kill();
                    continue;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    None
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

    /// Before the waiter exists, the caller still owns the child handle.
    /// Finish cleanup synchronously so dropping a future cannot skip reaping.
    fn setup<H, T>(
        &mut self,
        child: &mut dyn Child,
        handles: H,
        start: impl FnOnce(&H) -> Result<T, ToolError>,
    ) -> Result<(H, T), ToolError> {
        match start(&handles) {
            Ok(value) => Ok((handles, value)),
            Err(error) => {
                self.disarm();
                let _ = abort_pty_startup(child, REAP_GRACE, handles, || {
                    if let Some(tree) = &self.tree {
                        tree.kill();
                    }
                });
                Err(error)
            }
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

#[cfg(all(test, unix))]
mod unix_reader_tests {
    use super::*;
    use std::fs::File;
    use std::io::{self, Write};
    use std::os::fd::{AsFd, AsRawFd, RawFd};
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    // Reproduce a slave flushing its pending bytes between poll and read
    // without relying on terminal driver or scheduler timing.
    struct FlushOnce {
        file: File,
        flushed: Option<mpsc::Sender<()>>,
    }

    impl AsRawFd for FlushOnce {
        fn as_raw_fd(&self) -> RawFd {
            self.file.as_raw_fd()
        }
    }

    impl Read for FlushOnce {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if let Some(tx) = self.flushed.take() {
                let mut pending = [0; 1];
                self.file.read_exact(&mut pending)?;
                assert_eq!(pending, *b"x");
                let err = self.file.read(out).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
                tx.send(()).unwrap();
                return Err(err);
            }
            self.file.read(out)
        }
    }

    #[test]
    fn stale_pty_readiness_preserves_later_output_and_still_honors_stop_or_eof() {
        for cancel in [true, false] {
            let (master, mut peer) = UnixStream::pair().unwrap();
            let timeout = Duration::from_secs(5);
            let (tx, flushed) = mpsc::channel();
            let reader = FlushOnce {
                file: nonblocking_pty_master(master.as_fd()).unwrap(),
                flushed: Some(tx),
            };
            drop(master);
            let (sent, data) = mpsc::channel();
            let (done, finished) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let signal = stop.clone();
            let worker = std::thread::spawn(move || {
                read_pty_unix(reader, &signal, |chunk| {
                    for byte in chunk {
                        sent.send(*byte).unwrap();
                    }
                });
                done.send(()).unwrap();
            });
            peer.write_all(b"x").unwrap();
            flushed.recv_timeout(timeout).unwrap();
            peer.write_all(b"next").unwrap();
            for byte in b"next" {
                assert_eq!(data.recv_timeout(timeout).unwrap(), *byte);
            }
            if cancel {
                stop.store(true, Ordering::Release);
            } else {
                peer.shutdown(std::net::Shutdown::Write).unwrap();
            }
            finished.recv_timeout(timeout).unwrap();
            worker.join().unwrap();
            assert!(data.try_recv().is_err());
        }
    }
}

#[cfg(test)]
mod allocation_tests {
    use super::*;

    #[tokio::test]
    async fn failed_quoted_pipe_setup_waits_for_the_child_and_drains_a_live_reader() {
        use std::io::Write;
        use std::process::Stdio;
        use tokio::process::Command;

        for reject_reader in [true, false] {
            #[cfg(unix)]
            let mut command = {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", "read line"]);
                command
            };
            #[cfg(windows)]
            let mut command = {
                let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
                let mut command = Command::new(root.join("System32/cmd.exe"));
                command
                    .args(["/D", "/S", "/C"])
                    .raw_arg(r#""set /p "line="""#);
                command
            };
            let (mut reader, mut writer) = std::io::pipe().unwrap();
            writer.write_all(b"probe").unwrap();
            command
                .stdin(Stdio::piped())
                .stdout(Stdio::from(writer.try_clone().unwrap()))
                .stderr(Stdio::from(writer))
                .kill_on_drop(true);
            let mut child = command.spawn().unwrap();
            drop(command);
            let _input = child.stdin.take().unwrap();
            assert!(child.try_wait().unwrap().is_none());
            #[cfg(windows)]
            let mut job = reject_reader.then(|| {
                child
                    .raw_handle()
                    .and_then(ProcessTree::from_handle)
                    .unwrap()
            });
            #[cfg(unix)]
            let mut job = None;
            let stop = AtomicBool::new(false);
            let drained = Arc::new(AtomicBool::new(false));
            let observed = Arc::clone(&drained);
            let result = start_pipe_reader(&mut child, &mut job, &stop, |done| {
                if reject_reader {
                    return Err(std::io::Error::other("reader rejected"));
                }
                std::thread::Builder::new()
                    .spawn(move || {
                        let mut data = Vec::new();
                        reader.read_to_end(&mut data).unwrap();
                        observed.store(data.starts_with(b"probe"), Ordering::Release);
                        let _ = done.send(());
                    })
                    .map(drop)
            })
            .await;
            let expected = if reject_reader {
                "reader rejected"
            } else {
                "failed to supervise the shell's Windows job"
            };
            assert!(matches!(result, Err(ToolError::Io(message)) if message == expected));
            assert!(child.id().is_none(), "child handle has not been waited");
            assert!(job.is_none());
            assert_eq!(drained.load(Ordering::Acquire), !reject_reader);
            assert!(
                !stop.load(Ordering::Relaxed),
                "reader did not finish before its deadline"
            );
        }
    }

    #[test]
    fn failed_reader_setup_reaps_with_or_without_tree_and_never_signals_after_exit() {
        for with_tree in [true, false] {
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
                let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
                let mut shell = CommandBuilder::new(root.join("System32/cmd.exe"));
                shell.args(["/D", "/S", "/C", "set /p line="]);
                shell
            };
            scrub_inherited_pty_env(&mut command);
            let pair = native_pty_system().openpty(PtySize::default()).unwrap();
            let mut child = pair.slave.spawn_command(command).unwrap();
            drop(pair.slave);
            let tree = if with_tree {
                ProcessTree::from_child(child.as_ref())
            } else {
                None
            };
            let mut guard = TreeGuard::new(tree, child.clone_killer());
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
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while std::fs::read_to_string(&marker).as_deref().ok() != Some(pid.as_str()) {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            assert!(child.try_wait().unwrap().is_none());
            let started = std::time::Instant::now();
            let result = guard.setup::<_, ()>(child.as_mut(), pair.master, |_| {
                Err(ToolError::Io("reader unavailable".into()))
            });
            assert!(started.elapsed() < REAP_GRACE);
            assert!(
                matches!(result, Err(ToolError::Io(message)) if message == "reader unavailable")
            );
            assert!(!guard.armed);
            assert!(child.try_wait().unwrap().is_some());
            let status = abort_pty_startup(child.as_mut(), REAP_GRACE, (), || {
                panic!("re-signalled a reaped child")
            });
            assert!(status.is_some());
        }
    }

    #[tokio::test]
    async fn temporary_pty_pressure_is_bounded_and_success_is_returned_once() {
        let token = CancellationToken::new();
        let mut attempts = 0;
        let terminal = allocate_terminal(&token, 5000, || {
            attempts += 1;
            if attempts == 1 {
                Err("busy")
            } else {
                Ok("ready")
            }
        })
        .await
        .unwrap();
        assert_eq!(terminal, "ready");
        assert_eq!(attempts, 2);

        let mut failures = 0;
        let error = allocate_terminal(&token, 5000, || {
            failures += 1;
            Err::<(), _>(format!("failure {failures}"))
        })
        .await
        .unwrap_err();
        assert_eq!(failures, 3);
        assert!(matches!(error, ToolError::Io(detail) if detail.ends_with("failure 3")));
    }

    #[tokio::test]
    async fn cancellation_and_short_deadlines_prevent_another_pty_attempt() {
        for stop in [false, true] {
            let token = CancellationToken::new();
            let mut attempts = 0;
            let result = allocate_terminal(&token, if stop { 5000 } else { 1 }, || {
                attempts += 1;
                if stop {
                    token.cancel();
                }
                Err::<(), _>("busy")
            })
            .await;
            assert_eq!(attempts, 1);
            if stop {
                assert!(matches!(result, Err(ToolError::Cancelled)));
            } else {
                assert!(matches!(result, Err(ToolError::Io(_))));
            }
        }
    }
}
