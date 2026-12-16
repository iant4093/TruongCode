//! Stdio transport: spawn a child process and speak newline-delimited JSON-RPC.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use tokio::task::JoinHandle;

use super::protocol;
use super::transport::{NotificationHandler, RpcTransport};
use super::{McpError, McpServerConfig};

/// How long `close` waits for a child to exit after its stdin is closed before killing it.
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_millis(100);
/// Upper bound for reaping a killed child process.
const REAP_TIMEOUT: Duration = Duration::from_secs(3);

/// State shared between the transport and its stdout reader task.
struct StdioShared {
    server: String,
    stdin: AsyncMutex<Option<ChildStdin>>,
    pending: StdMutex<HashMap<u64, oneshot::Sender<Result<Value, McpError>>>>,
    /// T87: handler for server notifications (set by the manager).
    notification_handler: StdMutex<Option<NotificationHandler>>,
    next_id: AtomicU64,
    closed: AtomicBool,
}

impl StdioShared {
    fn transport_closed(&self, message: impl Into<String>) -> McpError {
        McpError::TransportClosed {
            server: self.server.clone(),
            message: message.into(),
        }
    }

    fn pending_guard(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Result<Value, McpError>>>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Fail every in-flight request so callers never wait on a dead child.
    fn fail_pending(&self, message: &str) {
        let pending = {
            let mut guard = self.pending_guard();
            std::mem::take(&mut *guard)
        };
        for (_, sender) in pending {
            let _ = sender.send(Err(self.transport_closed(message)));
        }
    }

    /// Serialize one JSON-RPC message as a single line and write it to the child's stdin.
    async fn write_value(&self, value: &Value) -> Result<(), McpError> {
        let mut line = serde_json::to_string(value).map_err(|error| {
            McpError::Protocol(format!("failed to encode JSON-RPC message: {error}"))
        })?;
        line.push('\n');
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err(self.transport_closed("stdin is closed"));
        };
        if let Err(error) = stdin.write_all(line.as_bytes()).await {
            self.closed.store(true, Ordering::SeqCst);
            return Err(McpError::Io(format!(
                "failed to write to MCP server `{}`: {error}",
                self.server
            )));
        }
        if let Err(error) = stdin.flush().await {
            self.closed.store(true, Ordering::SeqCst);
            return Err(McpError::Io(format!(
                "failed to flush MCP server `{}` stdin: {error}",
                self.server
            )));
        }
        Ok(())
    }
}

/// Removes a pending request entry when its future is dropped (for example on cancellation).
struct PendingGuard<'a> {
    shared: &'a StdioShared,
    id: u64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.shared.pending.lock() {
            pending.remove(&self.id);
        }
    }
}

/// Stdio JSON-RPC transport over a spawned child process.
pub(crate) struct StdioTransport {
    shared: Arc<StdioShared>,
    child: StdMutex<Option<Child>>,
    tasks: StdMutex<Vec<JoinHandle<()>>>,
    shutdown_started: AtomicBool,
}

impl StdioTransport {
    /// Spawn `config.command` and start draining its stdout/stderr.
    pub(crate) fn spawn(server: &str, config: &McpServerConfig) -> Result<Self, McpError> {
        let command = config
            .command
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| McpError::InvalidConfig {
                server: server.to_owned(),
                message: "stdio transport requires a non-empty `command`".to_owned(),
            })?;

        let mut child_command = Command::new(command);
        child_command.args(&config.args);
        // The child inherits the parent environment; `env` entries extend/override it.
        // Provider key variables exported for the agent itself are scrubbed so an
        // MCP server cannot read them just by existing. An entry explicitly set in
        // the (trusted, global) server config may still pass one through.
        for (name, _value) in std::env::vars_os() {
            let name_text = name.to_string_lossy();
            let is_provider_key = name_text.ends_with("_API_KEY")
                || matches!(
                    name_text.as_ref(),
                    "ANTHROPIC_API_KEY" | "OPENAI_API_KEY" | "META_API_KEY"
                );
            if is_provider_key && !config.env.contains_key(name_text.as_ref()) {
                child_command.env_remove(&name);
            }
        }
        child_command.envs(config.env.iter());
        if let Some(cwd) = config.cwd.as_deref().filter(|value| !value.is_empty()) {
            child_command.current_dir(cwd);
        }
        child_command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        child_command.kill_on_drop(true);

        let mut child = child_command.spawn().map_err(|error| McpError::Spawn {
            server: server.to_owned(),
            message: format!("failed to spawn `{command}`: {error}"),
        })?;
        let missing_pipe = |pipe: &str| McpError::Spawn {
            server: server.to_owned(),
            message: format!("spawned child did not expose a {pipe} pipe"),
        };
        let stdin = child.stdin.take().ok_or_else(|| missing_pipe("stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| missing_pipe("stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| missing_pipe("stderr"))?;

        let shared = Arc::new(StdioShared {
            server: server.to_owned(),
            stdin: AsyncMutex::new(Some(stdin)),
            pending: StdMutex::new(HashMap::new()),
            notification_handler: StdMutex::new(None),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
        });

        // Drain stderr into tracing: a child that fills the stderr pipe must never block.
        let stderr_server = server.to_owned();
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        tracing::debug!(
                            target: "opencode_integrations::mcp",
                            server = %stderr_server,
                            "stderr: {line}"
                        );
                    }
                    Ok(None) => break,
                    Err(error) => {
                        tracing::debug!(
                            target: "opencode_integrations::mcp",
                            server = %stderr_server,
                            "stderr read error: {error}"
                        );
                        break;
                    }
                }
            }
        });

        // Read stdout lines and dispatch JSON-RPC responses to waiting request futures.
        let reader_shared = shared.clone();
        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let value: Value = match serde_json::from_str(trimmed) {
                            Ok(value) => value,
                            Err(error) => {
                                tracing::warn!(
                                    target: "opencode_integrations::mcp",
                                    server = %reader_shared.server,
                                    "ignoring non-JSON line on MCP stdout: {error}"
                                );
                                continue;
                            }
                        };
                        // A line can be one message or a JSON-RPC batch. Route each candidate:
                        // answer server requests, dispatch server notifications (T87), then
                        // resolve pending request responses. Unknown/malformed notifications are
                        // ignored and never break the read loop.
                        let candidates: Vec<&Value> = match &value {
                            Value::Array(items) => items.iter().collect(),
                            other => vec![other],
                        };
                        for candidate in candidates {
                            if let Some(reply) = protocol::server_request_reply(candidate) {
                                if let Err(error) = reader_shared.write_value(&reply).await {
                                    tracing::debug!(
                                        target: "opencode_integrations::mcp",
                                        server = %reader_shared.server,
                                        "failed to answer server request: {error}"
                                    );
                                }
                                continue;
                            }
                            if let Some((method, params)) = protocol::notification_parts(candidate)
                            {
                                let notification = protocol::parse_notification(method, params);
                                let handler = reader_shared
                                    .notification_handler
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .clone();
                                if let Some(handler) = handler {
                                    handler(notification);
                                }
                                continue;
                            }
                            let Some(id) = protocol::response_id(candidate) else {
                                // Unrelated message.
                                continue;
                            };
                            let sender = reader_shared.pending_guard().remove(&id);
                            if let Some(sender) = sender {
                                if let Some(outcome) = protocol::take_response(candidate, id) {
                                    let _ = sender.send(outcome);
                                }
                            }
                        }
                    }
                    Ok(None) => {
                        reader_shared.closed.store(true, Ordering::SeqCst);
                        reader_shared.fail_pending("server closed stdout");
                        break;
                    }
                    Err(error) => {
                        reader_shared.closed.store(true, Ordering::SeqCst);
                        reader_shared.fail_pending(&format!("failed to read stdout: {error}"));
                        break;
                    }
                }
            }
        });

        Ok(Self {
            shared,
            child: StdMutex::new(Some(child)),
            tasks: StdMutex::new(vec![reader_task, stderr_task]),
            shutdown_started: AtomicBool::new(false),
        })
    }

    fn take_tasks(&self) -> Vec<JoinHandle<()>> {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        tasks.drain(..).collect()
    }

    fn take_child(&self) -> Option<Child> {
        self.child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Close stdin, give the child a brief chance to exit, then kill and reap it.
    async fn shutdown_child(&self) {
        if self.shutdown_started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.fail_pending("transport closed by client");
        // Closing stdin lets a cooperative child exit on its own. Bound the wait for the stdin
        // lock so a writer blocked on a full pipe can never stall shutdown; the kill below
        // unblocks it.
        if let Ok(mut stdin) =
            tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, self.shared.stdin.lock()).await
        {
            stdin.take();
        }
        if let Some(mut child) = self.take_child() {
            let exited_gracefully = matches!(
                tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.wait()).await,
                Ok(Ok(_))
            );
            if !exited_gracefully {
                let _ = child.start_kill();
                match tokio::time::timeout(REAP_TIMEOUT, child.wait()).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => tracing::debug!(
                        target: "opencode_integrations::mcp",
                        server = %self.shared.server,
                        "failed to reap MCP child: {error}"
                    ),
                    Err(_) => tracing::warn!(
                        target: "opencode_integrations::mcp",
                        server = %self.shared.server,
                        "timed out reaping MCP child process"
                    ),
                }
            }
        }
        for task in self.take_tasks() {
            task.abort();
        }
    }

    /// Synchronous best-effort teardown used by `Drop` and [`RpcTransport::close_sync`].
    fn shutdown_sync(&self) {
        if self.shutdown_started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shared.closed.store(true, Ordering::SeqCst);
        if let Ok(mut stdin) = self.shared.stdin.try_lock() {
            stdin.take();
        }
        if let Some(mut child) = self.take_child() {
            let _ = child.start_kill();
            // Dropping a tokio child hands it to tokio's orphan reaper; the kill was requested.
            drop(child);
        }
        self.shared.fail_pending("transport closed");
        for task in self.take_tasks() {
            task.abort();
        }
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        self.shutdown_sync();
    }
}

#[async_trait]
impl RpcTransport for StdioTransport {
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value, McpError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(self.shared.transport_closed("transport is closed"));
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.shared.pending_guard().insert(id, sender);
        let _guard = PendingGuard {
            shared: &self.shared,
            id,
        };
        let message = protocol::request_message(id, method, params);
        if let Err(error) = self.shared.write_value(&message).await {
            self.shared.fail_pending(&error.to_string());
            return Err(error);
        }
        match receiver.await {
            Ok(outcome) => outcome,
            Err(_) => Err(self
                .shared
                .transport_closed(format!("connection closed before `{method}` completed"))),
        }
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(self.shared.transport_closed("transport is closed"));
        }
        let message = protocol::notification_message(method, params);
        self.shared.write_value(&message).await
    }

    fn set_notification_handler(&self, handler: Option<NotificationHandler>) {
        *self
            .shared
            .notification_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = handler;
    }

    async fn close(&self) {
        self.shutdown_child().await;
    }

    fn close_sync(&self) {
        self.shutdown_sync();
    }
}
