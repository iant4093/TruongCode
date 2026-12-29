//! A foreground launch has one owner. A handoff moves that same owner
//! (child, process tree, reader and PTY) into the background supervisor.
//! No spawn or permission check is repeated, and a failed transfer leaves
//! the original deadline, cancellation path and output buffer intact.

use super::{
    capture::Output, foreground_output, timeout_message, ReaderTask, TreeGuard, DEFAULT_TIMEOUT_MS,
    REAP_GRACE,
};
use crate::background::{handed_off, open_log, render_spawn, ShellLog};
use crate::handoff::{request, ForegroundShells};
use opencode_core::background_shells::{
    BackgroundShells, KillReason, ShellCompletion, ShellEntry, ShellStatus,
};
use opencode_core::{secret_redaction::Redactor, ToolContext, ToolError, ToolOutput};
use portable_pty::ExitStatus;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub(super) struct Foreground<'a> {
    pub ctx: &'a ToolContext,
    pub workdir: &'a Path,
    pub command: &'a str,
    pub timeout_ms: Option<u64>,
    pub handoffs: Option<&'a ForegroundShells>,
    pub log_root: Option<&'a Path>,
    pub redactor: &'a Redactor,
}

impl Foreground<'_> {
    pub fn timeout(&self) -> u64 {
        self.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)
    }

    /// An unregistered entry retains the actual start time and a bounded
    /// tail, even if the foreground capture has already hit its cap. It
    /// consumes no registry slot and creates no log or notice.
    pub fn capture(&self, pid: Option<u32>) -> Arc<Mutex<Capture>> {
        let entry = pid.filter(|_| self.handoffs.is_some()).map(|pid| {
            let entry = Arc::new(
                ShellEntry::new(
                    self.ctx.session_id,
                    self.ctx.workspace_root.clone(),
                    self.redactor.redact(self.command),
                    Some(pid),
                )
                .with_workdir(self.workdir)
                .with_origin(self.ctx.message_id),
            );
            entry.set_redactor(self.redactor.clone());
            entry
        });
        Arc::new(Mutex::new(Capture {
            output: Some(Output::default()),
            entry,
            log: None,
        }))
    }

    pub async fn run(
        self,
        mut process: Process,
        reader: ReaderTask,
        exited: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let timeout = tokio::time::sleep(Duration::from_millis(self.timeout()));
        tokio::pin!(timeout);
        let mut ticket = self.handoffs.and_then(|host| {
            let capture = reader.output.lock().unwrap_or_else(|p| p.into_inner());
            host.register(self.ctx, capture.entry.as_ref()?, &exited)
        });
        loop {
            tokio::select! {
                biased;
                _ = self.ctx.cancel.cancelled() => {
                    drop(ticket);
                    process.stop().await;
                    reader.collect().await;
                    return Err(ToolError::Cancelled);
                }
                status = process.wait(false) => {
                    drop(ticket);
                    let raw = reader.collect().await;
                    return foreground_output(raw, status?, self.redactor);
                }
                _ = &mut timeout => {
                    drop(ticket);
                    process.stop().await;
                    let raw = reader.collect().await;
                    return Err(ToolError::Timeout(timeout_message(self.timeout(), raw, self.redactor)));
                }
                reply = request(&mut ticket) => {
                    if reply.is_closed() || self.ctx.cancel.is_cancelled() || exited.is_cancelled()
                        || timeout.is_elapsed() || !process.running() {
                        continue;
                    }
                    // Commit without an await point. Before registration,
                    // dropping the future kills the child. Afterwards the
                    // registry and its supervisor own every resource.
                    let Some(entry) = reader.output.lock().unwrap_or_else(|p| p.into_inner())
                        .promote(self.log_root, self.redactor) else {
                        continue;
                    };
                    drop(ticket);
                    // Only a deliberate manual handoff may remove the
                    // implicit wait limit. Steering preserves both deadlines.
                    let steered = reply.is_steer();
                    let limit = if steered { Some(self.timeout()) } else { self.timeout_ms };
                    let deadline = limit.map(|_| timeout.deadline());
                    if let Some(deadline) = deadline {
                        entry.set_deadline(deadline);
                    }
                    tokio::spawn(supervise(process, reader, entry.clone(), deadline));
                    reply.acknowledge();
                    return Ok(handed_off(render_spawn(&entry, self.workdir, limit), steered));
                }
            }
        }
    }
}

/// The reader is the only producer. It uses this same lock while switching
/// from a foreground capture to a background log, so output cannot be lost,
/// reordered or fed to the streaming redactor twice.
pub(super) struct Capture {
    output: Option<Output>,
    entry: Option<Arc<ShellEntry>>,
    log: Option<Arc<ShellLog>>,
}

impl Capture {
    pub fn append(&mut self, bytes: &[u8]) {
        if let Some(output) = &mut self.output {
            output.append(bytes);
        }
        if let Some(entry) = &self.entry {
            entry.append_output(bytes);
        }
        if let Some(log) = &self.log {
            log.append(bytes);
        }
    }

    fn promote(&mut self, root: Option<&Path>, redactor: &Redactor) -> Option<Arc<ShellEntry>> {
        let entry = self.entry.as_ref()?;
        BackgroundShells::global().register(entry.clone()).ok()?;
        // Never advertise a full log if a verbose command has already
        // discarded bytes. Its newest tail continues uninterrupted.
        if let Some(prefix) = self.output.take().and_then(Output::into_complete) {
            self.log = open_log(root, entry, redactor);
            if let Some(log) = &self.log {
                log.append(&prefix);
            }
        }
        Some(entry.clone())
    }

    pub fn finish(&mut self) -> Output {
        if let (Some(log), Some(entry)) = (self.log.take(), self.entry.take()) {
            log.finish(&entry);
        }
        self.output.take().unwrap_or_default()
    }
}

pub(super) enum Process {
    Pty {
        guard: TreeGuard,
        waiter: tokio::task::JoinHandle<std::io::Result<ExitStatus>>,
        // Dropping ConPTY stdin early terminates the live command.
        #[cfg(windows)]
        _writer: Box<dyn std::io::Write + Send>,
    },
    #[cfg(windows)]
    Pipe {
        child: Box<tokio::process::Child>,
        job: Option<super::ProcessTree>,
    },
}

impl Process {
    fn running(&mut self) -> bool {
        match self {
            Self::Pty { waiter, .. } => !waiter.is_finished(),
            #[cfg(windows)]
            Self::Pipe { child, .. } => matches!(child.try_wait(), Ok(None)),
        }
    }

    async fn wait(&mut self, background: bool) -> Result<ExitStatus, ToolError> {
        match self {
            Self::Pty { guard, waiter, .. } => {
                let status = waiter
                    .await
                    .map_err(|error| {
                        ToolError::Other(format!("command waiter task failed: {error}"))
                    })?
                    .map_err(|error| {
                        ToolError::Io(format!("failed to wait for command: {error}"))
                    })?;
                if background {
                    // Match the background pipe supervisor: stop any
                    // descendants that inherited the terminal.
                    if let Some(tree) = &guard.tree {
                        tree.kill();
                    }
                }
                guard.disarm();
                Ok(status)
            }
            #[cfg(windows)]
            Self::Pipe { child, job } => {
                let status = child.wait().await?;
                // KILL_ON_JOB_CLOSE also closes inherited pipe handles.
                drop(job.take());
                Ok(status.into())
            }
        }
    }

    async fn stop(&mut self) {
        match self {
            Self::Pty { guard, waiter, .. } => {
                if !waiter.is_finished() {
                    guard.kill();
                }
                if tokio::time::timeout(REAP_GRACE, waiter).await.is_ok() {
                    guard.disarm();
                }
            }
            #[cfg(windows)]
            Self::Pipe { child, job } => {
                drop(job.take());
                let _ = tokio::time::timeout(REAP_GRACE, child.kill()).await;
            }
        }
    }
}

async fn supervise(
    mut process: Process,
    reader: ReaderTask,
    entry: Arc<ShellEntry>,
    deadline: Option<Instant>,
) {
    // Subscribe before checking. A shutdown or kill can arrive before this
    // future is first polled and must be honored immediately.
    let mut kill = entry.subscribe_kill();
    let outcome = tokio::select! {
        biased;
        _ = kill.wait_for(Option::is_some) => None,
        result = process.wait(true) => Some(result),
        _ = async {
            match deadline {
                Some(end) => tokio::time::sleep_until(end).await,
                None => std::future::pending().await,
            }
        } => {
            entry.request_kill(KillReason::TimedOut);
            None
        }
    };
    let reason = entry.kill_reason();
    if outcome.is_none() {
        process.stop().await;
    }
    drop(process);
    reader.collect().await;
    let status = match reason {
        Some(KillReason::Killed) => ShellStatus::Killed,
        Some(KillReason::TimedOut) => ShellStatus::TimedOut,
        None => ShellStatus::Exited,
    };
    let exit_code = outcome
        .and_then(Result::ok)
        .filter(|result| result.signal().is_none())
        .map(|result| result.exit_code() as i32);
    entry.finish(ShellCompletion {
        status,
        exit_code,
        // portable-pty exposes only a localized signal name, not its number.
        signal: None,
        completed_at: opencode_core::now_millis().max(entry.started_at()),
    });
}
