//! Stdio transport: spawn a child process and speak newline-delimited JSON-RPC.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::{oneshot, Mutex as AsyncMutex};
use tokio::task::JoinHandle;

use super::limits::MAX_WIRE_BYTES;
use super::protocol;
use super::transport::{NotificationHandler, RpcTransport};
use super::{McpError, McpServerConfig};
use crate::child_command::ServerChild;

/// How long `close` waits for a child to exit after its stdin is closed before killing it.
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_millis(100);
/// Upper bound for reaping a killed child process.
const REAP_TIMEOUT: Duration = Duration::from_secs(3);

/// Bound even an unterminated line before UTF-8 or JSON decoding.
async fn read_frame(
    reader: &mut (impl AsyncBufRead + Unpin),
    limit: usize,
) -> std::io::Result<Option<String>> {
    let mut frame = String::new();
    match reader
        .take((limit + 1) as u64)
        .read_line(&mut frame)
        .await?
    {
        0 => Ok(None),
        bytes if bytes > limit => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "MCP response exceeded frame size limit",
        )),
        _ => Ok(Some(frame)),
    }
}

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

    /// The manager owns the other end of the notification channel. Losing
    /// either pipe retires this exact connection even while no tool is active.
    fn lost(&self, message: &str) {
        self.closed.store(true, Ordering::SeqCst);
        self.fail_pending(message);
        self.notification_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    /// Serialize one JSON-RPC message as a single line and write it to the child's stdin.
    async fn write_value(&self, value: &Value) -> Result<(), McpError> {
        let mut line = serde_json::to_string(value).map_err(|error| {
            McpError::Protocol(format!("failed to encode JSON-RPC message: {error}"))
        })?;
        line.push('\n');
        let mut guard = self.stdin.lock().await;
        // A request can race with EOF between its initial check and
        // insertion into the pending map. Never wait for a lost reply.
        if self.closed.load(Ordering::SeqCst) {
            return Err(self.transport_closed("transport is closed"));
        }
        let Some(stdin) = guard.as_mut() else {
            return Err(self.transport_closed("stdin is closed"));
        };
        if let Err(error) = stdin.write_all(line.as_bytes()).await {
            self.lost("server stdin is unavailable");
            return Err(McpError::Io(format!(
                "failed to write to MCP server `{}`: {error}",
                self.server
            )));
        }
        if let Err(error) = stdin.flush().await {
            self.lost("server stdin is unavailable");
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
    child: StdMutex<Option<ServerChild>>,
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

        let cwd = config
            .cwd
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(std::path::Path::new);
        let mut child = crate::child_command::spawn(command, &config.args, &config.env, cwd)
            .map_err(|error| McpError::Spawn {
                server: server.to_owned(),
                message: format!("failed to spawn `{command}`: {error}"),
            })?;
        let missing_pipe = |pipe: &str| McpError::Spawn {
            server: server.to_owned(),
            message: format!("spawned child did not expose a {pipe} pipe"),
        };
        let stdin = child
            .process
            .stdin
            .take()
            .ok_or_else(|| missing_pipe("stdin"))?;
        let stdout = child
            .process
            .stdout
            .take()
            .ok_or_else(|| missing_pipe("stdout"))?;
        let stderr = child
            .process
            .stderr
            .take()
            .ok_or_else(|| missing_pipe("stderr"))?;

        let shared = Arc::new(StdioShared {
            server: server.to_owned(),
            stdin: AsyncMutex::new(Some(stdin)),
            pending: StdMutex::new(HashMap::new()),
            notification_handler: StdMutex::new(None),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
        });

        // A child may print unbounded lines or credentials to stderr. Drain
        // the pipe in fixed-size chunks, without copying its content to logs.
        let stderr_server = server.to_owned();
        let stderr_task = tokio::spawn(async move {
            let mut stderr = stderr;
            if let Err(error) = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await {
                tracing::debug!(target: "opencode_integrations::mcp", server = %stderr_server, "stderr read error: {error}");
            }
        });

        // Read stdout lines and dispatch JSON-RPC responses to waiting request futures.
        let reader_shared = shared.clone();
        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_frame(&mut reader, MAX_WIRE_BYTES).await {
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
                        reader_shared.lost("server closed stdout");
                        break;
                    }
                    Err(error) => {
                        reader_shared.lost(&format!("failed to read stdout: {error}"));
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

    fn take_child(&self) -> Option<ServerChild> {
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
                tokio::time::timeout(GRACEFUL_EXIT_TIMEOUT, child.process.wait()).await,
                Ok(Ok(_))
            );
            if !exited_gracefully {
                let _ = child.start_kill();
                match tokio::time::timeout(REAP_TIMEOUT, child.process.wait()).await {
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
    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        _schema: Option<&Value>,
    ) -> Result<Value, McpError> {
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
        let mut slot = self
            .shared
            .notification_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !self.shared.closed.load(Ordering::SeqCst) {
            *slot = handler;
        }
    }

    async fn close(&self) {
        self.shutdown_child().await;
    }

    fn close_sync(&self) {
        self.shutdown_sync();
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;

    #[tokio::test]
    async fn read_frame_bounds_an_unterminated_line_and_preserves_other_frames() {
        let mut bytes = &b"one\nnext\n01234567"[..];
        assert_eq!(
            read_frame(&mut bytes, 4).await.unwrap().as_deref(),
            Some("one\n")
        );
        assert_eq!(
            read_frame(&mut bytes, 5).await.unwrap().as_deref(),
            Some("next\n")
        );
        assert_eq!(
            read_frame(&mut bytes, 3).await.unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        assert_eq!(bytes, b"4567");
    }
}
