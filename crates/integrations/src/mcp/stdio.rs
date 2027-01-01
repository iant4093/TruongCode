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

mod reply;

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
        self.write_committed(value, || {}).await
    }

    async fn write_committed(
        &self,
        value: &Value,
        committed: impl FnOnce(),
    ) -> Result<(), McpError> {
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
        self.write_frame(stdin, line.as_bytes(), committed).await
    }

    async fn write_frame(
        &self,
        stdin: &mut (impl tokio::io::AsyncWrite + Unpin),
        line: &[u8],
        committed: impl FnOnce(),
    ) -> Result<(), McpError> {
        // A previous caller may have been dropped after its complete
        // newline was accepted, while the OS was still confirming delivery.
        // Resolve that write under the same stdin lock before starting ours.
        // Cancellation here commits nothing and must not close a healthy pipe.
        self.flush_frame(stdin).await?;
        if self.closed.load(Ordering::SeqCst) {
            return Err(self.transport_closed("transport is closed"));
        }
        // A dropped write_all can leave half a request on the wire. Never
        // let a later line complete it or be interpreted as its arguments.
        let mut frame = FrameGuard(Some(self));
        if let Err(error) = stdin.write_all(line).await {
            frame.0 = None;
            self.lost("server stdin is unavailable");
            return Err(McpError::Io(format!(
                "failed to write to MCP server `{}`: {error}",
                self.server
            )));
        }
        // Windows child pipes use a blocking worker. The server may see
        // the entire frame before the flush future is polled again. Commit
        // synchronously here so a dropped waiter can cancel the exact ID.
        frame.0 = None;
        committed();
        self.flush_frame(stdin).await
    }

    async fn flush_frame(
        &self,
        stdin: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> Result<(), McpError> {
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
    pub(crate) fn spawn(
        server: &str,
        config: &McpServerConfig,
        handler: NotificationHandler,
        mut verify_initial_rejection: bool,
    ) -> Result<Self, McpError> {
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
            notification_handler: StdMutex::new(Some(handler)),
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
                            Err(_) => match reply::recover(trimmed) {
                                Some(reply::Recovery::Complete(response)) => response,
                                Some(reply::Recovery::Invalid(id)) => {
                                    let sender = reader_shared.pending_guard().remove(&id);
                                    if let Some(sender) = sender {
                                        let _ = sender.send(Err(McpError::Protocol(
                                            "Invalid JSON in response from local MCP server."
                                                .into(),
                                        )));
                                    }
                                    continue;
                                }
                                None => {
                                    tracing::debug!(
                                        target: "opencode_integrations::mcp",
                                        server = %reader_shared.server,
                                        "ignoring unrecognized MCP stdout line"
                                    );
                                    continue;
                                }
                            },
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
                                if let Some(mut outcome) = protocol::take_response(candidate, id) {
                                    // Only the first exchange on a fresh fallback child is
                                    // initialize. Keep normal peers' lenient response parsing.
                                    if std::mem::take(&mut verify_initial_rejection)
                                        && matches!(
                                            outcome,
                                            Err(McpError::Rpc { code: -32022, .. })
                                        )
                                        && !protocol::version_mismatch(trimmed.as_bytes(), id)
                                    {
                                        outcome = Err(McpError::Protocol(
                                            "Invalid MCP version rejection during initialization."
                                                .into(),
                                        ));
                                    }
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
        if let Err(error) = self
            .shared
            .write_committed(&message, || {
                if method != "initialize" {
                    guard.sent = Some(&self.cancellations);
                }
            })
            .await
        {
            self.shared.fail_pending(&error.to_string());
            return Err(error);
        }
        *params = message.as_object_mut().and_then(|m| m.remove("params"));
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

    /// On Windows the subprocess can read the final newline before Tokio's
    /// blocking worker wakes the flush future. Model that exact ordering.
    #[derive(Default)]
    struct LateFlush {
        bytes: Vec<u8>,
        outstanding: bool,
        resume: bool,
        fail: bool,
    }

    impl tokio::io::AsyncWrite for LateFlush {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            bytes: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            assert!(
                !self.outstanding,
                "started another frame before resolving the first"
            );
            self.bytes.extend_from_slice(bytes);
            self.outstanding = true;
            std::task::Poll::Ready(Ok(bytes.len()))
        }

        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            use std::task::Poll;
            if self.outstanding && !self.resume {
                return Poll::Pending;
            }
            if self.fail {
                return Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
            }
            self.outstanding = false;
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn drop_after_newline_before_flush_cancels_once_and_reuses_only_a_good_pipe() {
        for fail in [false, true] {
            let shared = test_shared();
            let (tx, mut ids) = mpsc::channel(2);
            let (response, _) = oneshot::channel();
            shared.pending_guard().insert(42, response);
            let mut wire = LateFlush::default();
            let line = b"{\"id\":42}\n";
            {
                let mut pending = PendingGuard {
                    shared: &shared,
                    id: 42,
                    sent: None,
                };
                let mut task =
                    Box::pin(shared.write_frame(&mut wire, line, || pending.sent = Some(&tx)));
                tokio::select! {
                    biased;
                    result=&mut task=>panic!("unexpected early flush {result:?}"),
                    _=tokio::task::yield_now()=>{}
                }
            }
            assert_eq!(wire.bytes, line);
            assert!(wire.outstanding);
            assert!(
                !shared.closed.load(Ordering::SeqCst),
                "a complete line must not retire the connection"
            );
            assert_eq!(ids.try_recv().unwrap(), 42);
            assert!(ids.try_recv().is_err());
            assert!(shared.pending_guard().is_empty());

            // A third caller canceled while waiting for this flush has
            // committed nothing and must leave the pending frame intact.
            {
                let mut task = Box::pin(
                    shared.write_frame(&mut wire, b"unsent\n", || panic!("premature commit")),
                );
                tokio::select! {
                    biased;
                    result=&mut task=>panic!("previous flush still pending: {result:?}"),
                    _=tokio::task::yield_now()=>{}
                }
            }
            assert_eq!(wire.bytes, line);
            assert!(!shared.closed.load(Ordering::SeqCst));
            wire.resume = true;
            wire.fail = fail;
            let mut committed = false;
            let result = shared
                .write_frame(&mut wire, b"next\n", || committed = true)
                .await;
            assert_eq!(result.is_err(), fail);
            assert_eq!(committed, !fail);
            assert_eq!(shared.closed.load(Ordering::SeqCst), fail);
            if fail {
                assert_eq!(wire.bytes, line);
            } else {
                assert_eq!(wire.bytes, b"{\"id\":42}\nnext\n");
            }
        }
    }

    #[tokio::test]
    async fn dropping_an_exchange_during_a_partial_write_never_queues_its_cancel_id() {
        let shared = test_shared();
        let (tx, mut ids) = mpsc::channel(1);
        let (caller, _) = oneshot::channel();
        shared.pending_guard().insert(17, caller);
        let (other, reply) = oneshot::channel();
        shared.pending_guard().insert(18, other);
        let (mut writer, mut server) = tokio::io::duplex(1);
        {
            let mut pending = PendingGuard {
                shared: &shared,
                id: 17,
                sent: None,
            };
            let mut task = Box::pin(
                shared.write_frame(&mut writer, b"{\"id\":17}\n", || pending.sent = Some(&tx)),
            );
            let mut byte = [0u8];
            tokio::select! {
                result=&mut task=>panic!("frame must still be in flight {result:?}"),
                result=server.read_exact(&mut byte)=>{result.unwrap();}
            }
            assert_eq!(&byte, b"{");
        }
        assert!(shared.closed.load(Ordering::SeqCst));
        assert!(matches!(
            reply.await.unwrap(),
            Err(McpError::TransportClosed { .. })
        ));
        assert!(ids.try_recv().is_err());
        assert!(shared
            .write_frame(&mut writer, b"next\n", || panic!("dead connection"))
            .await
            .is_err());
        drop(writer);
        let mut rest = Vec::new();
        server.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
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
