//! Stdio transport: spawn a child process and speak newline-delimited JSON-RPC.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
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
        // A dropped write_all can leave half a request on the wire. Never
        // let a later line complete it or be interpreted as its arguments.
        let mut frame = FrameGuard(Some(self));
        if let Err(error) = stdin.write_all(line.as_bytes()).await {
            frame.0 = None;
            self.lost("server stdin is unavailable");
            return Err(McpError::Io(format!(
                "failed to write to MCP server `{}`: {error}",
                self.server
            )));
        }
        if let Err(error) = stdin.flush().await {
            frame.0 = None;
            self.lost("server stdin is unavailable");
            return Err(McpError::Io(format!(
                "failed to flush MCP server `{}` stdin: {error}",
                self.server
            )));
        }
        frame.0 = None;
        Ok(())
    }
}

struct FrameGuard<'a>(Option<&'a StdioShared>);

impl Drop for FrameGuard<'_> {
    fn drop(&mut self) {
        if let Some(shared) = self.0 {
            shared.lost("interrupted MCP frame");
        }
    }
}

/// Removes a pending request entry when its future is dropped (for example on cancellation).
struct PendingGuard<'a> {
    shared: &'a StdioShared,
    id: u64,
    sent: Option<&'a mpsc::Sender<u64>>,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        // The reader claims a completed id before waking the caller. Only
        // a dropped, fully sent request may win the same removal race.
        let pending = self.shared.pending_guard().remove(&self.id).is_some();
        if !pending || self.shared.closed.load(Ordering::SeqCst) {
            return;
        }
        if let Some(tx) = self.sent {
            if tx.try_send(self.id).is_err() {
                self.shared.lost("MCP cancellation queue unavailable");
            }
        }
    }
}

/// Stdio JSON-RPC transport over a spawned child process.
pub(crate) struct StdioTransport {
    root: Option<Arc<super::roots::Root>>,
    cancellations: mpsc::Sender<u64>,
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
        let root = if config.share_cwd {
            Some(Arc::new(
                cwd.and_then(super::roots::Root::open)
                    .ok_or_else(|| McpError::InvalidConfig {
                        server: server.to_owned(),
                        message: "Sharing requires a direct, accessible local working directory."
                            .to_owned(),
                    })?,
            ))
        } else {
            None
        };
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

        // Stdio has no per-request stream to close. One bounded sender per
        // process avoids spawning tasks from Drop or leaking a cancellation
        // onto a replacement connection. Normal shutdown owns the worker.
        let (cancellations, mut ids) = mpsc::channel::<u64>(64);
        let writer = shared.clone();
        let cancellation_task = tokio::spawn(async move {
            while let Some(id) = ids.recv().await {
                if writer.closed.load(Ordering::SeqCst) {
                    break;
                }
                let message = protocol::notification_message(
                    "notifications/cancelled",
                    Some(serde_json::json!({"requestId":id})),
                );
                if !matches!(
                    tokio::time::timeout(Duration::from_secs(3), writer.write_value(&message))
                        .await,
                    Ok(Ok(()))
                ) {
                    writer.lost("MCP cancellation could not be delivered");
                    break;
                }
            }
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
        let reader_root = root.clone();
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
                            if let Some(reply) = reader_root
                                .as_ref()
                                .and_then(|root| root.reply(candidate))
                                .or_else(|| protocol::server_request_reply(candidate))
                            {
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
                            // A malformed request is still not a response. Never
                            // remove a waiter just because its ID collides.
                            if candidate.get("method").is_some() {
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
            root,
            cancellations,
            shared,
            child: StdMutex::new(Some(child)),
            tasks: StdMutex::new(vec![reader_task, stderr_task, cancellation_task]),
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

impl StdioTransport {
    async fn exchange(&self, method: &str, params: &mut Option<Value>) -> Result<Value, McpError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(self.shared.transport_closed("transport is closed"));
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.shared.pending_guard().insert(id, sender);
        let mut guard = PendingGuard {
            shared: &self.shared,
            id,
            sent: None,
        };
        let mut message = protocol::request_message(id, method, params.take());
        if let Err(error) = self.shared.write_value(&message).await {
            self.shared.fail_pending(&error.to_string());
            return Err(error);
        }
        *params = message.as_object_mut().and_then(|m| m.remove("params"));
        if method != "initialize" {
            guard.sent = Some(&self.cancellations);
        }
        match receiver.await {
            Ok(outcome) => outcome,
            Err(_) => Err(self
                .shared
                .transport_closed(format!("connection closed before `{method}` completed"))),
        }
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
        let mut params = params;
        let Some(root) = self.root.as_ref() else {
            return self.exchange(method, &mut params).await;
        };
        if method == "initialize" {
            if let Some(body) = params.as_mut() {
                body["capabilities"]["roots"] = serde_json::json!({});
            }
        } else if let Some(body) = params
            .as_mut()
            .filter(|p| super::modern::is_modern_params(p))
        {
            body["_meta"]["io.modelcontextprotocol/clientCapabilities"]["roots"] =
                serde_json::json!({});
            let result = self.exchange(method, &mut params).await?;
            // A second input request is returned to the normal policy check,
            // never recursed through the local roots responder.
            if !root.resume(
                params
                    .as_mut()
                    .ok_or_else(|| McpError::Protocol("Missing MCP parameters".into()))?,
                &result,
            )? {
                return Ok(result);
            }
        }
        self.exchange(method, &mut params).await
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError> {
        if self.shared.closed.load(Ordering::SeqCst) {
            return Err(self.shared.transport_closed("transport is closed"));
        }
        if method == "notifications/initialized" {
            if let Some(root) = &self.root {
                root.initialized();
            }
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

    fn test_shared() -> StdioShared {
        StdioShared {
            server: "test".into(),
            stdin: AsyncMutex::new(None),
            pending: StdMutex::new(HashMap::new()),
            notification_handler: StdMutex::new(None),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
        }
    }

    #[tokio::test]
    async fn interrupted_frame_retires_the_pipe_and_wakes_all_waiters() {
        let shared = test_shared();
        let (tx, rx) = oneshot::channel();
        shared.pending_guard().insert(5, tx);
        let (mut writer, mut reader) = tokio::io::duplex(1);
        let mut task = Box::pin(async {
            let mut guard = FrameGuard(Some(&shared));
            writer.write_all(b"{\n").await.unwrap();
            guard.0 = None;
        });
        let mut byte = [0];
        tokio::select! {
            _=&mut task=>panic!("duplex must stall mid-frame"),
            outcome=reader.read_exact(&mut byte)=>{outcome.unwrap();}
        }
        assert_eq!(&byte, b"{");
        drop(task);
        assert!(shared.closed.load(Ordering::SeqCst));
        assert!(matches!(
            rx.await.unwrap(),
            Err(McpError::TransportClosed { .. })
        ));
        assert!(shared.write_value(&Value::Null).await.is_err());
    }

    #[test]
    fn pending_guard_only_marks_sent_live_requests_and_bounds_backpressure() {
        let shared = test_shared();
        let (tx, mut rx) = mpsc::channel(1);
        for id in 0..4 {
            let (call, _) = oneshot::channel();
            shared.pending_guard().insert(id, call);
            if id == 1 {
                shared.pending_guard().remove(&id);
            }
            drop(PendingGuard {
                shared: &shared,
                id,
                sent: (id != 0).then_some(&tx),
            });
            assert_eq!(shared.closed.load(Ordering::SeqCst), id == 3);
        }
        assert_eq!(rx.try_recv().unwrap(), 2);
        assert!(rx.try_recv().is_err());
    }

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
