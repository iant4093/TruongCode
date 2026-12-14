//! Transport seam for language servers.
//!
//! The default [`CommandTransport`] spawns the configured language server as a
//! child process and talks JSON-RPC over stdin/stdout (stderr is drained to
//! `tracing`). Tests and embedders can plug in another [`LspTransport`] (for
//! example an in-process `tokio::io::duplex` fake server) through
//! [`LspManager::with_transport`](crate::lsp::LspManager::with_transport).

use std::io;
use std::process::Stdio;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::process::{Child, Command};

use super::{lock_unpoisoned, Language, LspServerConfig};

/// A live byte-stream connection to one language server.
pub struct LspConnection {
    /// Bytes emitted by the server (its stdout or an in-process equivalent).
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
    /// Bytes written to the server (its stdin or an in-process equivalent).
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
    /// Process handle used to stop the server on shutdown/drop. `None` means
    /// there is no child process to clean up (for example an in-process fake).
    pub process: Option<Box<dyn LspServerProcess>>,
}

/// Creates connections to language servers.
///
/// The client calls [`LspTransport::connect`] lazily on the first diagnostics
/// request for a language and never again after a failure, so an
/// implementation must be cheap and must not block.
pub trait LspTransport: Send + Sync + 'static {
    /// Connect to (or spawn) the server for `language` described by `server`.
    fn connect(&self, language: Language, server: &LspServerConfig) -> io::Result<LspConnection>;
}

/// Lifecycle handle for the process backing an [`LspConnection`].
///
/// The client uses it for graceful shutdown (`wait_for_exit`) and as a fallback
/// from `Drop` (`kill`). The default implementation is [`CommandTransport`],
/// which wraps a `tokio::process::Child`.
#[async_trait]
pub trait LspServerProcess: Send + Sync {
    /// Best-effort immediate termination. Must be safe to call from `Drop` and
    /// more than once.
    fn kill(&self);

    /// Wait up to `timeout` for the process to exit on its own after a graceful
    /// `shutdown` request / `exit` notification / stdin close. Returns `true`
    /// when the process has exited within the timeout.
    async fn wait_for_exit(&self, timeout: Duration) -> bool;
}

/// Default transport: spawns the configured command as a child process.
///
/// The child gets piped stdin/stdout for JSON-RPC and a piped stderr that is
/// drained line-by-line to `tracing` so a chatty server cannot block. Spawned
/// children are marked `kill_on_drop`, so even a manager that is dropped
/// without awaiting [`LspManager::shutdown`](crate::lsp::LspManager::shutdown)
/// cannot leak a live server process.
#[derive(Debug, Clone, Copy, Default)]
pub struct CommandTransport;

impl LspTransport for CommandTransport {
    fn connect(&self, language: Language, server: &LspServerConfig) -> io::Result<LspConnection> {
        tracing::debug!(
            language = %language,
            command = %server.command,
            args = ?server.args,
            "spawning language server"
        );
        let mut command = Command::new(&server.command);
        command.args(&server.args);
        command.envs(&server.env);
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.kill_on_drop(true);

        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("language server stdin was not captured"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("language server stdout was not captured"))?;
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(drain_stderr(stderr));
        }
        let process = CommandProcess {
            child: StdMutex::new(Some(child)),
        };
        Ok(LspConnection {
            reader: Box::new(stdout),
            writer: Box::new(stdin),
            process: Some(Box::new(process)),
        })
    }
}

struct CommandProcess {
    child: StdMutex<Option<Child>>,
}

impl CommandProcess {
    /// Poll the child once. Returns `Ok(true)` when it has exited (and is now
    /// reaped), `Ok(false)` while it is still running.
    fn poll_exit(&self) -> io::Result<bool> {
        let mut guard = lock_unpoisoned(&self.child);
        let status = match guard.as_mut() {
            Some(child) => child.try_wait()?,
            None => return Ok(true),
        };
        if status.is_some() {
            *guard = None;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

#[async_trait]
impl LspServerProcess for CommandProcess {
    fn kill(&self) {
        let mut guard = lock_unpoisoned(&self.child);
        if let Some(child) = guard.as_mut() {
            if let Err(error) = child.start_kill() {
                tracing::debug!(error = %error, "failed to terminate language server process");
            }
        }
    }

    async fn wait_for_exit(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match self.poll_exit() {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => {
                    tracing::debug!(error = %error, "failed to poll language server process");
                    return false;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// Drain a language server's stderr into `tracing` so the pipe never fills up
/// and blocks the child.
async fn drain_stderr(stderr: tokio::process::ChildStderr) {
    let mut lines = BufReader::new(stderr).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                tracing::debug!(target: "opencode_integrations::lsp::stderr", "{}", line);
            }
            Ok(None) => break,
            Err(error) => {
                tracing::debug!(error = %error, "failed to read language server stderr");
                break;
            }
        }
    }
}
