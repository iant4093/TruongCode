//! One language-server session: spawn, handshake, document sync and
//! diagnostics collection.
//!
//! A session owns a reader task (parses framed JSON-RPC from the server),
//! a writer task (serializes outgoing frames), pending request channels, and
//! the last diagnostics published per canonical document path. Diagnostics
//! waits are woken by [`Notify`] and bounded by the configured timeout; server
//! EOF/crash marks the session dead, fails pending requests, and wakes waiters
//! immediately.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use lsp_types::{PublishDiagnosticsParams, TextDocumentSyncKind};
use opencode_core::lsp::LspDiagnostic;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{oneshot, Notify};
use tokio_util::sync::CancellationToken;

use super::document::Document;
use super::navigation::{
    hierarchy::{Origin, PendingCall},
    Capabilities, NavigationQuery, NavigationReply, PendingLocations,
};
use super::protocol::{
    encode_frame, initialize_params, normalize_publish, notification_message, request_message,
    response_message, sync_kind_from_result, FrameDecoder,
};
use super::symbols::NavigationError;
use super::transport::{LspConnection, LspServerProcess, LspTransport};
use super::uri::canonical_file_uri;
use super::{lock_unpoisoned, Language, LspConfig, LspServerConfig};

/// Bound on waiting for the `shutdown` request response during graceful close.
const SHUTDOWN_REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
/// Bound on flushing the `exit` notification / closing stdin during graceful close.
const SHUTDOWN_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);
/// Grace period for the process to exit after the `exit` notification / stdin
/// close during graceful shutdown.
const EXIT_GRACE: Duration = Duration::from_millis(500);
/// Bound on waiting for a killed process to be reaped.
const KILL_REAP_TIMEOUT: Duration = Duration::from_millis(500);
/// Size of one read from the server stdout.
const READ_CHUNK: usize = 8 * 1024;

/// Why a session could not be started.
#[derive(Debug, thiserror::Error)]
pub(crate) enum StartError {
    #[error("failed to spawn language server: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("timed out waiting for the initialize response")]
    InitializeTimeout,
    #[error("language server closed the connection during initialize")]
    Closed,
    #[error("initialize failed with server error {0}")]
    Rpc(i64),
}

/// A JSON-RPC error object returned by the server for one of our requests.
#[derive(Debug, Clone)]
struct RpcError {
    code: i64,
}

/// Why a request did not produce a result.
#[derive(Debug)]
enum RequestError {
    Timeout,
    Closed,
    Rpc(RpcError),
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Timeout => f.write_str("request timed out"),
            Self::Closed => f.write_str("server connection is closed"),
            Self::Rpc(error) => write!(f, "JSON-RPC error {}", error.code),
        }
    }
}

mod documents;
mod outbox;
use documents::{Documents, SyncAction};

/// Owns the background tasks of a session; taken once when the session closes.
struct SessionTasks {
    reader: tokio::task::JoinHandle<()>,
    writer: tokio::task::JoinHandle<()>,
}

impl SessionTasks {
    fn abort(&self) {
        self.reader.abort();
        self.writer.abort();
    }
}

/// Shared state between the session handle and its reader/writer tasks.
struct SessionInner {
    alive: AtomicBool,
    next_id: AtomicI64,
    writer_tx: StdMutex<Option<outbox::Sender>>,
    interrupted: CancellationToken,
    pending: StdMutex<HashMap<i64, oneshot::Sender<Result<Value, RpcError>>>>,
    process: StdMutex<Option<Arc<dyn LspServerProcess>>>,
    diagnostics: StdMutex<DiagnosticsState>,
    changed: Notify,
}

#[derive(Default)]
struct DiagnosticsState {
    /// Advance only for a publication accepted for a synchronized file.
    seq: u64,
    entries: HashMap<PathBuf, StoredDiagnostics>,
}

#[derive(Default)]
struct StoredDiagnostics {
    expected: i32,
    versioned: bool,
    seq: u64,
    diagnostics: Vec<LspDiagnostic>,
}

/// One live language-server session.
pub(crate) struct ServerSession {
    language: Language,
    wait_timeout: Duration,
    inner: Arc<SessionInner>,
    tasks: StdMutex<Option<SessionTasks>>,
    /// Serializes document sync + diagnostics waits for this language server so
    /// concurrent calls cannot interleave versions or deadlock.
    documents: tokio::sync::Mutex<Documents>,
    sync_kind: StdMutex<TextDocumentSyncKind>,
    navigation: std::sync::OnceLock<Capabilities>,
}

/// Dropping a caller must release the pending reply as well as the document
/// lock. A response racing a cancellation wins only if already delivered.
struct PendingRequest<'a> {
    owner: &'a SessionInner,
    id: i64,
    cancellable: bool,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        let pending = lock_unpoisoned(&self.owner.pending).remove(&self.id);
        if pending.is_some() && self.cancellable && self.owner.is_alive() {
            self.owner
                .send_notification("$/cancelRequest", json!({"id":self.id}));
        }
    }
}

struct Synced {
    uri: String,
    content: String,
    before_seq: Option<u64>,
}

impl SessionInner {
    fn new(process: Option<Arc<dyn LspServerProcess>>) -> (Arc<Self>, outbox::Receiver) {
        let (writer_tx, writer_rx) = outbox::channel();
        let inner = Arc::new(Self {
            alive: AtomicBool::new(true),
            next_id: AtomicI64::new(1),
            writer_tx: StdMutex::new(Some(writer_tx)),
            interrupted: CancellationToken::new(),
            pending: StdMutex::new(HashMap::new()),
            process: StdMutex::new(process),
            diagnostics: StdMutex::new(DiagnosticsState::default()),
            changed: Notify::new(),
        });
        (inner, writer_rx)
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Queue a framed JSON-RPC message for the writer task.
    fn send_value(&self, value: Value) -> bool {
        let frame = match encode_frame(&value) {
            Ok(frame) => frame,
            Err(error) => {
                tracing::warn!(error = %error, "failed to encode LSP message");
                return false;
            }
        };
        let sender = match lock_unpoisoned(&self.writer_tx).as_ref() {
            Some(sender) => sender.clone(),
            None => return false,
        };
        if sender.enqueue(frame) {
            return true;
        }
        // Neither the reader (which owes the server a response) nor an
        // editor action can block on stdin. Losing just one queued change
        // would leave later diagnostics attached to the wrong text.
        self.force_close();
        false
    }

    fn send_notification(&self, method: &str, params: Value) -> bool {
        self.send_value(notification_message(method, params))
    }

    /// Send a request and await its response (bounded by `timeout`).
    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RequestError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        lock_unpoisoned(&self.pending).insert(id, sender);
        if !self.send_value(request_message(id, method, params)) {
            lock_unpoisoned(&self.pending).remove(&id);
            return Err(RequestError::Closed);
        }
        let _pending = PendingRequest {
            owner: self,
            id,
            // All feature requests, including workspace/symbol and
            // callHierarchy/*, can be dropped while awaiting a reply.
            // Startup and shutdown have separate process cleanup.
            cancellable: !matches!(method, "initialize" | "shutdown"),
        };
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => Err(RequestError::Rpc(error)),
            Ok(Err(_)) => Err(RequestError::Closed),
            Err(_) => Err(RequestError::Timeout),
        }
    }

    fn latest_seq(&self, key: &Path) -> u64 {
        lock_unpoisoned(&self.diagnostics)
            .entries
            .get(key)
            .map(|entry| entry.seq)
            .unwrap_or(0)
    }

    /// Register before enqueueing didOpen/didChange, even for an immediate
    /// response. Servers without versions keep their last-known fallback.
    fn begin_version(&self, key: &Path, version: i32) -> u64 {
        let mut state = lock_unpoisoned(&self.diagnostics);
        let entry = state.entries.entry(key.to_owned()).or_default();
        entry.expected = version;
        if entry.versioned {
            // Explicitly bound to the previous revision. Never relabel it
            // as current, even if we time out waiting for the next result.
            entry.diagnostics.clear();
            entry.versioned = false;
        }
        entry.seq
    }

    fn store_diagnostics(&self, key: &Path, version: Option<i32>, diagnostics: Vec<LspDiagnostic>) {
        let mut state = lock_unpoisoned(&self.diagnostics);
        let seq = state.seq.wrapping_add(1);
        let Some(entry) = state.entries.get_mut(key) else {
            // Some servers publish entire workspaces. Only a document
            // actually synchronized through this session can fill its cache.
            return;
        };
        if version.is_some_and(|revision| revision != entry.expected) {
            return;
        }
        entry.seq = seq;
        entry.versioned = version.is_some();
        entry.diagnostics = diagnostics;
        state.seq = seq;
        drop(state);
        self.changed.notify_waiters();
    }

    /// Cached diagnostics for the canonical `key`, re-labelled with the path the
    /// caller asked for.
    fn cached_diagnostics(&self, key: &Path, requested: &Path) -> Vec<LspDiagnostic> {
        let state = lock_unpoisoned(&self.diagnostics);
        match state.entries.get(key) {
            Some(entry) => entry
                .diagnostics
                .iter()
                .map(|diagnostic| {
                    let mut diagnostic = diagnostic.clone();
                    diagnostic.path = requested.to_path_buf();
                    diagnostic
                })
                .collect(),
            None => Vec::new(),
        }
    }

    /// Close the outgoing channel; the writer task then drops stdin (EOF).
    fn close_writer(&self) {
        let sender = lock_unpoisoned(&self.writer_tx).take();
        drop(sender);
    }

    /// Drop all pending responders so in-flight requests fail with `Closed`.
    fn fail_pending(&self) {
        let pending = std::mem::take(&mut *lock_unpoisoned(&self.pending));
        drop(pending);
    }

    fn take_process(&self) -> Option<Arc<dyn LspServerProcess>> {
        lock_unpoisoned(&self.process).take()
    }

    /// Mark the session dead and wake every waiter (reader EOF / write error).
    fn mark_closed(&self) {
        let was_alive = self.alive.swap(false, Ordering::AcqRel);
        self.close_writer();
        self.fail_pending();
        if was_alive {
            self.changed.notify_waiters();
        }
    }

    /// Synchronously mark dead and kill the process (used from `Drop`).
    fn force_close(&self) {
        self.interrupted.cancel();
        let was_alive = self.alive.swap(false, Ordering::AcqRel);
        self.close_writer();
        self.fail_pending();
        if let Some(process) = self.take_process() {
            process.kill();
        }
        if was_alive {
            self.changed.notify_waiters();
        }
        // Wake waiters that registered between the swap and the notify above.
        self.changed.notify_waiters();
    }
}

impl ServerSession {
    /// Spawn/connect the server for `language` and perform the LSP handshake.
    pub(crate) async fn start(
        language: Language,
        server: &LspServerConfig,
        config: &LspConfig,
        transport: &Arc<dyn LspTransport>,
    ) -> Result<Arc<Self>, StartError> {
        let connection = transport.connect(language, server)?;
        let LspConnection {
            reader,
            writer,
            process,
        } = connection;
        let process: Option<Arc<dyn LspServerProcess>> = process.map(Arc::from);
        let (inner, writer_rx) = SessionInner::new(process);
        let writer_task = tokio::spawn(writer_loop(inner.clone(), writer, writer_rx));
        let reader_task = tokio::spawn(reader_loop(inner.clone(), reader));
        let session = Arc::new(Self {
            language,
            wait_timeout: config.wait_timeout,
            inner,
            tasks: StdMutex::new(Some(SessionTasks {
                reader: reader_task,
                writer: writer_task,
            })),
            documents: tokio::sync::Mutex::new(Documents::default()),
            sync_kind: StdMutex::new(TextDocumentSyncKind::FULL),
            navigation: std::sync::OnceLock::new(),
        });
        if let Err(error) = session.initialize(config, server).await {
            tracing::debug!(language = %language, error = %error, "language server initialization failed");
            session.abort().await;
            return Err(error);
        }
        Ok(session)
    }

    async fn initialize(
        &self,
        config: &LspConfig,
        server: &LspServerConfig,
    ) -> Result<(), StartError> {
        let mut params = initialize_params(config.root.as_deref());
        if let Some(options) = &server.initialization {
            params["initializationOptions"] = options.clone();
        }
        let result = match self
            .inner
            .request("initialize", params, config.initialize_timeout)
            .await
        {
            Ok(result) => result,
            Err(RequestError::Timeout) => return Err(StartError::InitializeTimeout),
            Err(RequestError::Closed) => return Err(StartError::Closed),
            Err(RequestError::Rpc(error)) => return Err(StartError::Rpc(error.code)),
        };
        self.navigation
            .get_or_init(|| Capabilities::from_server(&result["capabilities"]));
        let parsed: Option<lsp_types::InitializeResult> = match serde_json::from_value(result) {
            Ok(parsed) => Some(parsed),
            Err(_) => {
                tracing::debug!(
                    language = %self.language,
                    "initialize result did not match the LSP schema; assuming full document sync"
                );
                None
            }
        };
        let sync_kind = sync_kind_from_result(parsed.as_ref());
        *lock_unpoisoned(&self.sync_kind) = sync_kind;
        if !self.inner.send_notification("initialized", json!({})) {
            return Err(StartError::Closed);
        }
        tracing::debug!(language = %self.language, sync_kind = ?sync_kind, "language server initialized");
        Ok(())
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.inner.is_alive()
    }

    /// Ensure the on-disk content of `path` is synced to the server and collect
    /// its diagnostics.
    pub(crate) async fn diagnostics(
        &self,
        document: &Document,
        language_id: &str,
    ) -> Vec<LspDiagnostic> {
        // Keep the document lock until the final content check.
        let mut documents = self.documents.lock().await;
        let Some(sync) = self
            .synchronize(&mut documents, document, language_id, None)
            .await
        else {
            return Vec::new();
        };
        let key = &document.key;
        if let Some(seq) = sync.before_seq {
            self.wait_for_fresh(key, seq).await;
            if !self.is_alive() || document.read().await.as_ref() != Some(&sync.content) {
                return Vec::new();
            }
        }
        self.inner.cached_diagnostics(key, &document.path)
    }

    pub(crate) async fn navigate(
        self: &Arc<Self>,
        document: &Document,
        language_id: &str,
        expected: Option<&str>,
        query: NavigationQuery,
        root: &std::path::Path,
    ) -> Result<NavigationReply, NavigationError> {
        if !self
            .navigation
            .get()
            .is_some_and(|caps| caps.supports(query.action()))
        {
            return Err(NavigationError::Unsupported);
        }
        let mut documents = self.documents.lock().await;
        let sync = self
            .synchronize(&mut documents, document, language_id, expected)
            .await
            .ok_or(if expected.is_some() {
                NavigationError::Changed
            } else {
                NavigationError::Document
            })?;
        let result = self
            .navigation_request(query.method(), query.params(&sync.uri, &sync.content)?)
            .await?;
        let origin = Origin {
            session: Arc::downgrade(self),
            version: documents
                .version(&document.key)
                .ok_or(NavigationError::Changed)?,
        };
        let reply = query.project(&result, &sync.uri, &sync.content, document, root, origin)?;
        if !self.is_alive() || document.read().await.as_ref() != Some(&sync.content) {
            return Err(NavigationError::Changed);
        }
        Ok(reply)
    }

    async fn navigation_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, NavigationError> {
        self.inner
            .request(method, params, Duration::from_secs(5))
            .await
            .map_err(|error| match error {
                RequestError::Closed => NavigationError::Unavailable,
                RequestError::Timeout => NavigationError::Timeout,
                RequestError::Rpc(_) => NavigationError::Request,
            })
    }

    /// A permission question can remain open while other requests refresh,
    /// evict or reopen this document. Its opaque item belongs to exactly
    /// one server and one open-document version.
    pub(super) async fn follow_calls(
        &self,
        call: PendingCall,
        seed: PendingLocations,
        paths: &[PathBuf],
    ) -> Result<PendingLocations, NavigationError> {
        let documents = self.documents.lock().await;
        if !self.is_alive() || !call.current(&seed, |path| documents.version(path)) {
            return Err(NavigationError::Changed);
        }
        let verified = call.authorize(seed, paths).await?;
        let value = self
            .navigation_request(verified.method(), verified.params())
            .await?;
        if !self.is_alive() {
            return Err(NavigationError::Unavailable);
        }
        verified.project(&value).await
    }

    /// Sync and eviction share one per-language sequence for diagnostics
    /// and navigation. Never race a request against didChange or didClose.
    async fn synchronize(
        &self,
        documents: &mut Documents,
        document: &Document,
        language_id: &str,
        expected: Option<&str>,
    ) -> Option<Synced> {
        if !self.is_alive() || *lock_unpoisoned(&self.sync_kind) == TextDocumentSyncKind::NONE {
            return None;
        }
        let key = &document.key;
        let uri = canonical_file_uri(key)?.as_str().to_owned();
        let content = document.read().await?;
        if expected.is_some_and(|text| text != content) {
            return None;
        }
        let Some(sync) = documents.record(key, &content) else {
            // The signed version space is exhausted. Never reuse a version
            // in this process, even when a file is closed and reopened.
            self.force_close();
            return None;
        };
        let (method, params, version) = match sync {
            SyncAction::Cached => {
                return Some(Synced {
                    uri,
                    content,
                    before_seq: None,
                })
            }
            SyncAction::Open { version, evicted } => {
                if let Some(old) = evicted {
                    // Invalidate before sending because some servers publish
                    // a final empty result in response to didClose.
                    lock_unpoisoned(&self.inner.diagnostics)
                        .entries
                        .remove(&old);
                    let Some(previous) = canonical_file_uri(&old) else {
                        self.force_close();
                        return None;
                    };
                    if !self.inner.send_notification(
                        "textDocument/didClose",
                        json!({"textDocument":{"uri":previous.as_str()}}),
                    ) {
                        self.force_close();
                        return None;
                    }
                }
                (
                    "textDocument/didOpen",
                    json!({
                        "textDocument":{
                            "uri":uri.as_str(), "languageId":language_id, "version":version, "text":content
                        }
                    }),
                    version,
                )
            }
            SyncAction::Change { version } => {
                // A range-less content change is a full-text replacement in
                // LSP, valid for both Full and Incremental sync.
                (
                    "textDocument/didChange",
                    json!({
                        "textDocument":{"uri":uri.as_str(),"version":version},
                        "contentChanges":[{"text":content}]
                    }),
                    version,
                )
            }
        };
        let before_seq = self.inner.begin_version(key, version);
        if !self.inner.send_notification(method, params) {
            self.force_close();
            return None;
        }

        Some(Synced {
            uri,
            content,
            before_seq: Some(before_seq),
        })
    }

    /// Wait until `key` has diagnostics newer than `before_seq`, the timeout
    /// elapses, or the session dies.
    async fn wait_for_fresh(&self, key: &Path, before_seq: u64) {
        if self.wait_timeout.is_zero() {
            return;
        }
        let deadline = tokio::time::Instant::now() + self.wait_timeout;
        loop {
            let changed = self.inner.changed.notified();
            tokio::pin!(changed);
            // Register before checking the condition so a notification that
            // lands between the check and the await cannot be lost.
            changed.as_mut().enable();
            if !self.inner.is_alive() {
                return;
            }
            if self.inner.latest_seq(key) > before_seq {
                return;
            }
            if tokio::time::Instant::now() >= deadline {
                return;
            }
            tokio::select! {
                () = &mut changed => {}
                () = tokio::time::sleep_until(deadline) => return,
            }
        }
    }

    /// Gracefully stop the server: `shutdown` request, `exit` notification,
    /// stdin close, bounded wait for process exit, then kill + reap fallback.
    pub(crate) async fn shutdown(&self) {
        let was_alive = self.inner.alive.swap(false, Ordering::AcqRel);
        if was_alive {
            self.inner.changed.notify_waiters();
            let _ = self
                .inner
                .request("shutdown", Value::Null, SHUTDOWN_REQUEST_TIMEOUT)
                .await;
            let _ = self.inner.send_notification("exit", Value::Null);
        }
        self.inner.close_writer();
        self.inner.fail_pending();

        let mut tasks = lock_unpoisoned(&self.tasks).take();
        if let Some(tasks) = tasks.as_mut() {
            // Flush the queued `exit` notification and close stdin before
            // waiting for the process: aborting the writer task first could
            // drop the frame before it reaches the server.
            if tokio::time::timeout(SHUTDOWN_FLUSH_TIMEOUT, &mut tasks.writer)
                .await
                .is_err()
            {
                tasks.writer.abort();
            }
        }

        if let Some(process) = self.inner.take_process() {
            let exited = process.wait_for_exit(EXIT_GRACE).await;
            if !exited {
                process.kill();
                let _ = process.wait_for_exit(KILL_REAP_TIMEOUT).await;
            }
        }
        if let Some(tasks) = tasks {
            tasks.reader.abort();
            tasks.writer.abort();
        }
        self.inner.changed.notify_waiters();
    }

    /// Forcefully stop the server and reap the child when possible.
    pub(crate) async fn abort(&self) {
        let was_alive = self.inner.alive.swap(false, Ordering::AcqRel);
        self.inner.close_writer();
        self.inner.fail_pending();
        if was_alive {
            self.inner.changed.notify_waiters();
        }
        if let Some(process) = self.inner.take_process() {
            process.kill();
            let _ = process.wait_for_exit(KILL_REAP_TIMEOUT).await;
        }
        self.inner.changed.notify_waiters();
        self.abort_tasks();
    }

    /// Synchronous force-close used from `Drop` (no awaits possible there).
    pub(crate) fn force_close(&self) {
        self.inner.force_close();
        self.abort_tasks();
    }

    fn abort_tasks(&self) {
        if let Some(tasks) = lock_unpoisoned(&self.tasks).take() {
            tasks.abort();
        }
    }
}

impl Drop for ServerSession {
    fn drop(&mut self) {
        // Defensive: if a session is dropped without shutdown()/abort(), still
        // stop the child and the background tasks.
        self.force_close();
    }
}

async fn writer_loop(
    inner: Arc<SessionInner>,
    mut writer: Box<dyn AsyncWrite + Send + Unpin>,
    mut frames: outbox::Receiver,
) {
    let drain = async {
        while let Some(frame) = frames.recv().await {
            if let Err(error) = writer.write_all(&frame.bytes).await {
                tracing::debug!(error = %error, "failed to write to language server stdin");
                break;
            }
            if let Err(error) = writer.flush().await {
                tracing::debug!(error = %error, "failed to flush language server stdin");
                break;
            }
        }
        let _ = writer.shutdown().await;
    };
    // A graceful shutdown still flushes both shutdown and exit. A broken
    // transport must release its in-flight buffer even if a write is stuck.
    tokio::select! {
        biased;
        () = inner.interrupted.cancelled() => {},
        () = drain => {},
    }
    // stdin is gone (or a write failed): the server cannot receive anything else.
    inner.mark_closed();
}

async fn reader_loop(inner: Arc<SessionInner>, mut reader: Box<dyn AsyncRead + Send + Unpin>) {
    let mut decoder = FrameDecoder::new();
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        let next = tokio::select! {
            biased;
            () = inner.interrupted.cancelled()=>return,
            result=reader.read(&mut chunk)=>result,
        };
        match next {
            Ok(0) => {
                tracing::debug!("language server closed its stdout");
                break;
            }
            Ok(read) => {
                decoder.push(&chunk[..read]);
                loop {
                    match decoder.next_frame() {
                        Ok(Some(body)) => {
                            dispatch_message(&inner, &body);
                            if inner.interrupted.is_cancelled() {
                                return;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            tracing::debug!(error = %error, "invalid LSP frame from language server");
                            inner.mark_closed();
                            return;
                        }
                    }
                }
            }
            Err(error) => {
                tracing::debug!(error = %error, "failed to read from language server stdout");
                break;
            }
        }
    }
    inner.mark_closed();
}

fn dispatch_message(inner: &Arc<SessionInner>, body: &[u8]) {
    let message: Value = match serde_json::from_slice(body) {
        Ok(message) => message,
        Err(error) => {
            tracing::debug!(error = %error, "ignoring non-JSON LSP message body");
            return;
        }
    };
    let method = message.get("method").and_then(Value::as_str);
    // A JSON-RPC notification must omit `id`; tolerate an explicit null.
    let id = message.get("id").filter(|id| !id.is_null());
    match (method, id) {
        (Some(method), Some(id)) => answer_server_request(inner, method, id, message.get("params")),
        (Some(method), None) => handle_notification(inner, method, message.get("params")),
        (None, Some(id)) => handle_response(inner, id.as_i64(), message),
        (None, None) => tracing::trace!("ignoring JSON-RPC message without method or id"),
    }
}

/// Answer server-initiated requests so the server never stalls waiting for us.
fn answer_server_request(inner: &SessionInner, method: &str, id: &Value, params: Option<&Value>) {
    // A remote ID is echoed on the wire. Reject compound IDs and
    // oversized strings before duplicating a server-provided payload.
    if !id.is_number() && id.as_str().is_none_or(|s| s.len() > 4096) {
        inner.force_close();
        return;
    }
    let result = match method {
        "workspace/configuration" => {
            // One `null` per requested item: servers fall back to their defaults.
            let count = params
                .and_then(|params| params.get("items"))
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(0);
            if count > 4096 {
                inner.force_close();
                return;
            }
            Value::Array(vec![Value::Null; count])
        }
        "workspace/applyEdit" => json!({
            "applied": false,
            "failureReason": "opencode-rs LSP client is read-only",
        }),
        // client/registerCapability, client/unregisterCapability,
        // window/workDoneProgress/create, window/showMessageRequest, ...
        _ => Value::Null,
    };
    if !inner.send_value(response_message(id, result)) {
        tracing::trace!("could not answer language server request");
    }
}

fn handle_response(inner: &SessionInner, id: Option<i64>, mut message: Value) {
    let Some(request_id) = id else {
        tracing::trace!("ignoring response with a non-numeric id");
        return;
    };
    let Some(sender) = lock_unpoisoned(&inner.pending).remove(&request_id) else {
        tracing::trace!(request_id, "ignoring response for an unknown request id");
        return;
    };
    let outcome = match message.get("error") {
        Some(error) if !error.is_null() => Err(RpcError {
            code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
        }),
        _ => Ok(message
            .get_mut("result")
            .map(Value::take)
            .unwrap_or(Value::Null)),
    };
    let _ = sender.send(outcome);
}

fn handle_notification(inner: &SessionInner, method: &str, params: Option<&Value>) {
    if method != "textDocument/publishDiagnostics" {
        tracing::trace!("ignoring language server notification");
        return;
    }
    let Some(params) = params else {
        return;
    };
    // Deserialize by reference. Do not clone every diagnostic's related
    // locations and opaque server data into another JSON tree.
    match <PublishDiagnosticsParams as serde::Deserialize>::deserialize(params) {
        Ok(publish) => match normalize_publish(&publish) {
            Some((key, diagnostics)) => inner.store_diagnostics(&key, publish.version, diagnostics),
            None => tracing::trace!("ignoring diagnostics published for a non-file URI"),
        },
        Err(_) => {
            tracing::debug!("ignoring malformed publishDiagnostics notification");
        }
    }
}

#[cfg(test)]
mod revision_tests {
    use super::*;

    #[test]
    fn unsolicited_foreign_and_out_of_order_publications_do_not_advance_a_wait() {
        let (inner, _rx) = SessionInner::new(None);
        let key = Path::new("review.rs");
        for i in 0..200 {
            inner.store_diagnostics(Path::new(&format!("other-{i}.rs")), None, vec![]);
        }
        assert!(lock_unpoisoned(&inner.diagnostics).entries.is_empty());
        let initial = inner.begin_version(key, 1);
        inner.store_diagnostics(key, Some(1), vec![]);
        let before = inner.begin_version(key, 2);
        assert!(before > initial);
        for version in [-1, 0, 1, 3, i32::MAX] {
            inner.store_diagnostics(key, Some(version), vec![]);
            assert_eq!(inner.latest_seq(key), before);
        }
        inner.store_diagnostics(key, Some(2), vec![]);
        let current = inner.latest_seq(key);
        assert!(current > before);
        inner.store_diagnostics(key, Some(1), vec![]);
        assert_eq!(inner.latest_seq(key), current);
    }
}
