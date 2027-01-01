//! Integration tests for the lazy LSP diagnostics client (T2.F1).
//!
//! Tests use in-process fake servers and local subprocess fixtures for
//! transport checks. No installed language server is required.

use std::future::Future;
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::lsp::{DiagnosticSeverity, LspClient};
use opencode_integrations::lsp::{
    CommandTransport, Language, LspConfig, LspConnection, LspManager, LspServerConfig,
    LspServerProcess, LspTransport, NavigationError, DEFAULT_INITIALIZE_TIMEOUT,
    DEFAULT_WAIT_TIMEOUT,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

#[cfg(windows)]
#[tokio::test]
async fn windows_transport_kill_terminates_the_server_behind_a_cmd_shim() {
    const PROBE: &str = "TRUONGCODE_TEST_SHIM_PROBE";
    if std::env::var_os(PROBE).is_some() {
        // Holding inherited stdout open lets the parent distinguish the
        // server's exit from the batch launcher's exit.
        use std::io::Write;
        println!("server-running");
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_secs(15));
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let launcher = temp.path().join("server.cmd");
    std::fs::write(
        &launcher,
        concat!(
            "@echo off\r\n",
            "set /p start=\r\n",
            "\"%TRUONGCODE_TEST_SHIM_PROBE%\" --exact ",
            "windows_transport_kill_terminates_the_server_behind_a_cmd_shim --nocapture\r\n"
        ),
    )
    .unwrap();
    let server = LspServerConfig::new(launcher.to_str().unwrap())
        .with_env(PROBE, std::env::current_exe().unwrap().to_str().unwrap());
    let mut child = CommandTransport.connect(Language::Rust, &server).unwrap();
    child.writer.write_all(b"start\r\n").await.unwrap();
    child.writer.flush().await.unwrap();
    let mut lines = tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(child.reader));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let line = lines
                .next_line()
                .await
                .unwrap()
                .expect("server exited early");
            if line.contains("server-running") {
                break;
            }
        }
    })
    .await
    .unwrap();
    let process = child.process.unwrap();
    process.kill();
    assert!(process.wait_for_exit(Duration::from_secs(3)).await);
    tokio::time::timeout(Duration::from_secs(3), async {
        while lines.next_line().await.unwrap().is_some() {}
    })
    .await
    .expect("the child server still holds stdout after the launcher exited");
}

#[tokio::test]
async fn command_transport_scrubs_provider_keys_and_keeps_explicit_environment() {
    const STAGE: &str = "TRUONGCODE_TEST_LSP_TRANSPORT_STAGE";
    const SECRET: &str = "TRUONGCODE_TEST_LSP_INHERITED_Api_Key";
    const EXPLICIT: &str = "TRUONGCODE_TEST_LSP_EXPLICIT_API_KEY";
    // Run twice through the transport. The intermediate child supplies
    // the inherited dummy key without mutating the parallel test runner.
    // Serial libtest prints its progress prefix without a newline. Start
    // each child's success marker on a separate line for the exact match.
    let stage = std::env::var(STAGE).unwrap_or_default();
    if stage == "probe" {
        assert!(std::env::var_os(SECRET).is_none());
        assert_eq!(std::env::var(EXPLICIT).unwrap(), "configured");
        println!("\ntransport-probe-passed");
        return;
    }
    let executable = std::env::current_exe().unwrap();
    let server = LspServerConfig::new(executable.to_str().unwrap()).with_args([
        "--exact",
        "command_transport_scrubs_provider_keys_and_keeps_explicit_environment",
        "--nocapture",
    ]);
    let server = if stage == "intermediate" {
        assert_eq!(std::env::var(SECRET).unwrap(), "dummy");
        server
            .with_env(STAGE, "probe")
            .with_env(EXPLICIT, "configured")
    } else {
        server
            .with_env(STAGE, "intermediate")
            .with_env(SECRET, "dummy")
    };
    let stdout = command_output(server).await;
    assert!(
        stdout.lines().any(|line| line == "transport-probe-passed"),
        "{stdout}"
    );
    println!("\ntransport-probe-passed");
}

async fn command_output(server: LspServerConfig) -> String {
    let mut child = CommandTransport
        .connect(Language::TypeScript, &server)
        .unwrap();
    let mut stdout = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        child.reader.read_to_string(&mut stdout),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        child
            .process
            .unwrap()
            .wait_for_exit(Duration::from_secs(2))
            .await
    );
    stdout
}

#[cfg(windows)]
#[tokio::test]
async fn command_transport_resolves_npm_shim_and_preserves_quoted_arguments() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("tools with spaces");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("test-server.cmd"), "@echo off\r\necho ARG=%~1\r\n").unwrap();
    let server = LspServerConfig::new("test-server").with_env("Path", dir.to_str().unwrap());
    let output = command_output(server.clone().with_args(["hello world"])).await;
    assert_eq!(output.trim(), "ARG=hello world");
    assert!(matches!(
        CommandTransport.connect(Language::TypeScript, &server.with_args(["unsafe|arg"])),
        Err(error) if error.kind() == io::ErrorKind::InvalidInput
    ));
}

// ---------------------------------------------------------------------------
// Independent JSON-RPC framing used by the fake server side
// ---------------------------------------------------------------------------

fn encode_message(value: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(value).expect("serialize fake server message");
    let mut frame = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    frame.extend_from_slice(&body);
    frame
}

/// Build the percent-encoded `file://` URI a spec-compliant client is expected
/// to send for `path` (independent re-implementation for assertions).
fn expected_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let raw = raw.strip_prefix("//?/").unwrap_or(&raw);
    let normalized = if raw.starts_with('/') {
        raw.to_owned()
    } else {
        format!("/{raw}")
    };
    let mut uri = String::from("file://");
    for byte in normalized.bytes() {
        let ch = char::from(byte);
        if ch.is_ascii_alphanumeric() || matches!(ch, '/' | ':' | '-' | '.' | '_' | '~') {
            uri.push(ch);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

struct MessageReader {
    buffer: Vec<u8>,
}

impl MessageReader {
    fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    async fn read(&mut self, stream: &mut DuplexStream) -> Option<Value> {
        loop {
            if let Some(value) = self.take() {
                return Some(value);
            }
            let mut chunk = [0u8; 4096];
            let read = stream.read(&mut chunk).await.expect("fake server read");
            if read == 0 {
                return None;
            }
            self.buffer.extend_from_slice(&chunk[..read]);
        }
    }

    fn take(&mut self) -> Option<Value> {
        let header_end = self.buffer.windows(4).position(|w| w == b"\r\n\r\n")?;
        let header =
            std::str::from_utf8(&self.buffer[..header_end]).expect("client header is UTF-8");
        let length = header
            .split("\r\n")
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.trim().eq_ignore_ascii_case("content-length").then(|| {
                    value
                        .trim()
                        .parse::<usize>()
                        .expect("client Content-Length is numeric")
                })
            })
            .expect("client sent a Content-Length header");
        let start = header_end + 4;
        if self.buffer.len() < start + length {
            return None;
        }
        let body = self.buffer[start..start + length].to_vec();
        self.buffer.drain(..start + length);
        Some(serde_json::from_slice(&body).expect("client message is valid JSON"))
    }
}

struct FakeServerIo {
    stream: DuplexStream,
    reader: MessageReader,
    log: Arc<Mutex<Vec<Value>>>,
}

impl FakeServerIo {
    /// Read one client message and append it to the transport message log.
    async fn recv(&mut self) -> Option<Value> {
        let value = self.reader.read(&mut self.stream).await?;
        self.log
            .lock()
            .expect("fake server log lock")
            .push(value.clone());
        Some(value)
    }

    async fn expect_recv(&mut self, what: &str) -> Value {
        self.recv()
            .await
            .unwrap_or_else(|| panic!("fake server expected {what}"))
    }

    async fn send(&mut self, value: &Value) {
        let frame = encode_message(value);
        self.stream
            .write_all(&frame)
            .await
            .expect("fake server write");
        self.stream.flush().await.expect("fake server flush");
    }

    /// Write one message one small chunk at a time so the client's framing
    /// buffer has to reassemble across arbitrary chunk boundaries.
    async fn send_chunked(&mut self, value: &Value, chunk_size: usize) {
        let frame = encode_message(value);
        for chunk in frame.chunks(chunk_size.max(1)) {
            self.stream
                .write_all(chunk)
                .await
                .expect("fake server chunk write");
            self.stream.flush().await.expect("fake server chunk flush");
            // Yield instead of sleeping: Tokio's 1 ms timer is coarse on
            // Windows (~15 ms), which made the chunked fixture outlast the
            // client's 500 ms diagnostics wait.
            tokio::task::yield_now().await;
        }
    }

    async fn send_raw(&mut self, bytes: &[u8]) {
        self.stream
            .write_all(bytes)
            .await
            .expect("fake server raw write");
        self.stream.flush().await.expect("fake server raw flush");
    }
}

type HandlerFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
type Handler = Box<dyn FnOnce(DuplexStream) -> HandlerFuture + Send>;
type ConnectFn = Box<dyn Fn(Language, &LspServerConfig) -> io::Result<LspConnection> + Send + Sync>;

/// A fake server transport: the first `connect` spawns the scripted handler on
/// an in-process duplex pipe.
struct ScriptedTransport {
    connect: ConnectFn,
    calls: Mutex<Vec<(Language, LspServerConfig)>>,
}

impl ScriptedTransport {
    fn new<F>(connect: F) -> Arc<Self>
    where
        F: Fn(Language, &LspServerConfig) -> io::Result<LspConnection> + Send + Sync + 'static,
    {
        Arc::new(Self {
            connect: Box::new(connect),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<(Language, LspServerConfig)> {
        self.calls.lock().expect("transport call log lock").clone()
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("transport call log lock").len()
    }
}

impl LspTransport for ScriptedTransport {
    fn connect(&self, language: Language, server: &LspServerConfig) -> io::Result<LspConnection> {
        self.calls
            .lock()
            .expect("transport call log lock")
            .push((language, server.clone()));
        (self.connect)(language, server)
    }
}

struct FakeServer {
    transport: Arc<ScriptedTransport>,
    log: Arc<Mutex<Vec<Value>>>,
}

impl FakeServer {
    fn manager(&self, config: LspConfig) -> LspManager {
        LspManager::with_transport(config, self.transport.clone())
    }

    /// All client -> server messages observed by the fake server, in order.
    fn messages(&self) -> Vec<Value> {
        self.log.lock().expect("fake server log lock").clone()
    }

    fn methods(&self) -> Vec<String> {
        self.messages()
            .iter()
            .filter_map(|message| {
                message
                    .get("method")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    }
}

fn fake_server_inner<F, Fut>(handler: F, process: Option<Box<dyn LspServerProcess>>) -> FakeServer
where
    F: FnOnce(FakeServerIo) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let log: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let log_for_handler = log.clone();
    let handler: Handler = Box::new(move |stream| {
        let io = FakeServerIo {
            stream,
            reader: MessageReader::new(),
            log: log_for_handler.clone(),
        };
        Box::pin(handler(io))
    });
    let handler_slot: Mutex<Option<Handler>> = Mutex::new(Some(handler));
    let process_slot: Mutex<Option<Box<dyn LspServerProcess>>> = Mutex::new(process);
    let transport = ScriptedTransport::new(move |_, _| {
        let handler = handler_slot
            .lock()
            .expect("fake handler lock")
            .take()
            .ok_or_else(|| io::Error::other("fake transport was connected more than once"))?;
        let process = process_slot.lock().expect("fake process lock").take();
        let (client_side, server_side) = tokio::io::duplex(1024);
        tokio::spawn(handler(server_side));
        let (reader, writer) = tokio::io::split(client_side);
        Ok(LspConnection {
            reader: Box::new(reader),
            writer: Box::new(writer),
            process,
        })
    });
    FakeServer { transport, log }
}

fn fake_server<F, Fut>(handler: F) -> FakeServer
where
    F: FnOnce(FakeServerIo) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    fake_server_inner(handler, None)
}

fn fake_server_with_process<F, Fut>(handler: F, process: Box<dyn LspServerProcess>) -> FakeServer
where
    F: FnOnce(FakeServerIo) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    fake_server_inner(handler, Some(process))
}

// ---------------------------------------------------------------------------
// Fake server helpers
// ---------------------------------------------------------------------------

async fn accept_initialize_with(
    io: &mut FakeServerIo,
    capabilities: Value,
    chunk_size: usize,
) -> Value {
    let request = io.expect_recv("initialize request").await;
    assert_eq!(
        request["method"], "initialize",
        "the first client message must be the initialize request"
    );
    assert!(
        request["id"].is_i64(),
        "initialize must carry a numeric request id: {request}"
    );
    let response = json!({
        "jsonrpc": "2.0",
        "id": request["id"].clone(),
        "result": { "capabilities": capabilities },
    });
    if chunk_size > 0 {
        io.send_chunked(&response, chunk_size).await;
    } else {
        io.send(&response).await;
    }
    let initialized = io.expect_recv("initialized notification").await;
    assert_eq!(initialized["method"], "initialized");
    assert!(
        initialized.get("id").is_none(),
        "initialized must be a notification without an id"
    );
    request
}

async fn accept_initialize(io: &mut FakeServerIo, chunk_size: usize) -> Value {
    accept_initialize_with(io, json!({"textDocumentSync": 1}), chunk_size).await
}

async fn publish_diagnostics(
    io: &mut FakeServerIo,
    uri: &str,
    diagnostics: Value,
    chunk_size: usize,
) {
    let message = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": { "uri": uri, "diagnostics": diagnostics },
    });
    if chunk_size > 0 {
        io.send_chunked(&message, chunk_size).await;
    } else {
        io.send(&message).await;
    }
}

/// Reply to the LSP `shutdown` request and stop at the `exit` notification.
async fn serve_until_shutdown(io: &mut FakeServerIo) {
    while let Some(message) = io.recv().await {
        match message.get("method").and_then(Value::as_str) {
            Some("shutdown") => {
                let response = json!({
                    "jsonrpc": "2.0",
                    "id": message["id"].clone(),
                    "result": null,
                });
                io.send(&response).await;
            }
            Some("exit") => break,
            _ => {}
        }
    }
}

#[derive(Default)]
struct ProcessCounters {
    kills: AtomicUsize,
    waits: AtomicUsize,
}

struct RecordingProcess {
    counters: Arc<ProcessCounters>,
}

#[async_trait]
impl LspServerProcess for RecordingProcess {
    fn kill(&self) {
        self.counters.kills.fetch_add(1, Ordering::SeqCst);
    }

    async fn wait_for_exit(&self, _timeout: Duration) -> bool {
        self.counters.waits.fetch_add(1, Ordering::SeqCst);
        true
    }
}

fn base_config(root: &Path) -> LspConfig {
    LspConfig::default().with_root(root)
}

/// Wait until the fake server's recorded message log contains `method`.
///
/// The client writes the `exit` notification to the pipe before returning from
/// `shutdown()`; the fake server task still has to read it.
async fn wait_for_method(server: &FakeServer, method: &str) {
    for _ in 0..200 {
        if server.methods().iter().any(|seen| seen == method) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!(
        "fake server never received `{method}`; recorded methods: {:?}",
        server.methods()
    );
}

fn diagnostic_error(message: &str) -> Value {
    json!({
        "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
        "severity": 1,
        "message": message,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn defaults_cover_rs_ts_py_and_500ms_wait() {
    assert_eq!(DEFAULT_WAIT_TIMEOUT, Duration::from_millis(500));
    assert_eq!(DEFAULT_INITIALIZE_TIMEOUT, Duration::from_secs(10));

    let config = LspConfig::default();
    assert_eq!(config.wait_timeout, Duration::from_millis(500));
    assert_eq!(config.initialize_timeout, Duration::from_secs(10));

    let rust = config
        .server(Language::Rust)
        .expect("rust server configured");
    assert_eq!(rust.command, "rust-analyzer");
    assert!(rust.args.is_empty());

    let typescript = config
        .server(Language::TypeScript)
        .expect("typescript server configured");
    assert_eq!(typescript.command, "typescript-language-server");
    assert_eq!(typescript.args, vec!["--stdio".to_owned()]);

    let python = config
        .server(Language::Python)
        .expect("python server configured");
    assert_eq!(python.command, "pyright-langserver");
    assert_eq!(python.args, vec!["--stdio".to_owned()]);

    assert_eq!(
        Language::ALL,
        [Language::Rust, Language::TypeScript, Language::Python]
    );
    assert_eq!(
        Language::from_path(Path::new("src/main.rs")),
        Some(Language::Rust)
    );
    assert_eq!(
        Language::from_path(Path::new("web/app.ts")),
        Some(Language::TypeScript)
    );
    assert_eq!(
        Language::from_path(Path::new("script.py")),
        Some(Language::Python)
    );
    assert_eq!(
        Language::from_path(Path::new("script.PY")),
        Some(Language::Python)
    );
    assert_eq!(Language::from_path(Path::new("script.js")), None);
    assert_eq!(Language::from_path(Path::new("README.md")), None);
    assert_eq!(Language::from_path(Path::new("Makefile")), None);
    assert_eq!(Language::Rust.language_id(), "rust");
    assert_eq!(Language::TypeScript.language_id(), "typescript");
    assert_eq!(Language::Python.language_id(), "python");

    let manager = LspManager::new();
    assert_eq!(manager.config().wait_timeout, Duration::from_millis(500));
    assert!(!manager.is_closed());

    let custom = LspServerConfig::new("custom-server")
        .with_args(["--stdio", "--flag"])
        .with_env("OPENCODE_TEST", "1");
    assert_eq!(custom.command, "custom-server");
    assert_eq!(custom.args, vec!["--stdio".to_owned(), "--flag".to_owned()]);
    assert_eq!(
        custom.env.get("OPENCODE_TEST").map(String::as_str),
        Some("1")
    );

    let config = config
        .without_language(Language::Python)
        .with_server(Language::Rust, custom.clone());
    assert!(config.server(Language::Python).is_none());
    assert_eq!(config.server(Language::Rust), Some(&custom));

    let config = config
        .with_root("/tmp/workspace")
        .with_wait_timeout(Duration::from_millis(25));
    assert_eq!(config.root.as_deref(), Some(Path::new("/tmp/workspace")));
    assert_eq!(config.wait_timeout, Duration::from_millis(25));
    let config = config.with_initialize_timeout(Duration::from_millis(75));
    assert_eq!(config.initialize_timeout, Duration::from_millis(75));
    assert!(config.without_root().root.is_none());
}

#[tokio::test]
async fn initialize_did_open_and_normalized_diagnostics() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nested = dir.path().join("my dir");
    std::fs::create_dir_all(&nested).expect("create nested directory");
    let file = nested.join("caf\u{e9} main.rs");
    let initial_text = "fn main() {\n    let unused = 1;\n}\n";
    std::fs::write(&file, initial_text).expect("write source file");

    // Publish via a path with a `..` segment (and, on macOS, the `/var` symlink):
    // the client can only match it after percent-decoding AND canonicalizing.
    let published_path = nested.join("..").join("my dir").join("caf\u{e9} main.rs");
    let published_uri = expected_file_uri(&published_path);
    let server_text = initial_text.to_owned();
    let server_file = file.clone();

    let server = fake_server(move |mut io| async move {
        let initialize = accept_initialize(&mut io, 3).await;

        let open = io.expect_recv("didOpen notification").await;
        assert_eq!(open["method"], "textDocument/didOpen");
        let text_document = &open["params"]["textDocument"];
        assert_eq!(text_document["text"], json!(server_text));
        assert_eq!(text_document["languageId"], json!("rust"));
        assert_eq!(text_document["version"], json!(1));
        let opened_uri = text_document["uri"]
            .as_str()
            .expect("didOpen uri")
            .to_owned();
        assert!(
            opened_uri.contains("my%20dir"),
            "spaces must be percent-encoded in didOpen URIs: {opened_uri}"
        );
        assert!(
            opened_uri.contains("caf%C3%A9"),
            "non-ASCII bytes must be percent-encoded in didOpen URIs: {opened_uri}"
        );
        let canonical_file = std::fs::canonicalize(&server_file).expect("canonicalize file");
        assert_eq!(opened_uri, expected_file_uri(&canonical_file));
        assert_ne!(
            published_uri, opened_uri,
            "publish URI is deliberately non-canonical"
        );

        let diagnostics = json!([
            {
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "severity": 1,
                "code": 42,
                "source": "rustc",
                "message": "expected `;`, found `caf\u{e9} \u{2615}`",
            },
            {
                "range": {"start": {"line": 4, "character": 3}, "end": {"line": 4, "character": 9}},
                "severity": 2,
                "code": "unused_variables",
                "source": "rustc",
                "message": "unused variable",
            },
            {
                "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}},
                "severity": 3,
                "message": "information",
            },
            {
                "range": {"start": {"line": 2, "character": 1}, "end": {"line": 2, "character": 2}},
                "severity": 4,
                "message": "hint",
            },
            {
                "range": {"start": {"line": 3, "character": 2}, "end": {"line": 3, "character": 3}},
                "message": "omitted severity defaults to hint",
            },
        ]);
        // Small chunks split the header, body and multi-byte UTF-8 sequences.
        publish_diagnostics(&mut io, &published_uri, diagnostics, 7).await;
        io.send(&json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {"type": 3, "message": "ignored"}})).await;
        assert_eq!(initialize["method"], "initialize");
        serve_until_shutdown(&mut io).await;
    });

    let config = base_config(dir.path()).with_wait_timeout(Duration::from_millis(500));
    let manager = server.manager(config);
    let diagnostics = manager.diagnostics(&file).await;

    assert_eq!(
        diagnostics.len(),
        5,
        "expected five normalized diagnostics: {diagnostics:?}"
    );
    for diagnostic in &diagnostics {
        assert_eq!(
            diagnostic.path, file,
            "returned path must be the requested path"
        );
    }

    assert_eq!(diagnostics[0].line, 1);
    assert_eq!(diagnostics[0].column, 1);
    assert_eq!(diagnostics[0].severity, DiagnosticSeverity::Error);
    assert_eq!(
        diagnostics[0].message,
        "expected `;`, found `caf\u{e9} \u{2615}`"
    );
    assert_eq!(diagnostics[0].source.as_deref(), Some("rustc"));
    assert_eq!(diagnostics[0].code.as_deref(), Some("42"));

    assert_eq!(diagnostics[1].line, 5);
    assert_eq!(diagnostics[1].column, 4);
    assert_eq!(diagnostics[1].severity, DiagnosticSeverity::Warning);
    assert_eq!(diagnostics[1].source.as_deref(), Some("rustc"));
    assert_eq!(diagnostics[1].code.as_deref(), Some("unused_variables"));

    assert_eq!(diagnostics[2].line, 2);
    assert_eq!(diagnostics[2].column, 1);
    assert_eq!(diagnostics[2].severity, DiagnosticSeverity::Information);
    assert_eq!(diagnostics[2].source, None);
    assert_eq!(diagnostics[2].code, None);

    assert_eq!(diagnostics[3].line, 3);
    assert_eq!(diagnostics[3].column, 2);
    assert_eq!(diagnostics[3].severity, DiagnosticSeverity::Hint);

    assert_eq!(diagnostics[4].line, 4);
    assert_eq!(diagnostics[4].column, 3);
    assert_eq!(diagnostics[4].severity, DiagnosticSeverity::Hint);
    assert_eq!(diagnostics[4].source, None);
    assert_eq!(diagnostics[4].code, None);

    // Protocol-level assertions on what the client sent.
    let messages = server.messages();
    let methods = server.methods();
    assert_eq!(
        methods,
        ["initialize", "initialized", "textDocument/didOpen"],
        "unexpected client messages: {messages:?}"
    );
    let initialize = &messages[0];
    let params = &initialize["params"];
    let canonical_root = std::fs::canonicalize(dir.path()).expect("canonicalize root");
    let expected_root_uri = expected_file_uri(&canonical_root);
    assert_eq!(params["rootUri"], json!(expected_root_uri));
    assert_eq!(
        params["rootPath"],
        json!(canonical_root.to_string_lossy().into_owned())
    );
    assert_eq!(
        params["workspaceFolders"][0]["uri"],
        json!(expected_root_uri)
    );
    assert!(params["capabilities"].is_object());
    assert_eq!(
        params["capabilities"]["textDocument"]["synchronization"]["dynamicRegistration"],
        json!(false)
    );
    assert!(params["capabilities"]["textDocument"]["publishDiagnostics"].is_object());
    assert_eq!(params["clientInfo"]["name"], json!("opencode-rs"));
    assert_eq!(messages[1]["params"], json!({}));
    assert!(messages[1].get("id").is_none());

    let calls = server.transport.calls();
    assert_eq!(calls.len(), 1, "one language, one server");
    assert_eq!(calls[0].0, Language::Rust);
    assert_eq!(calls[0].1.command, "rust-analyzer");
    assert!(calls[0].1.args.is_empty());

    manager.shutdown().await;
    assert_eq!(server.transport.call_count(), 1);
}

#[tokio::test]
async fn did_change_sends_full_text_and_refreshes_diagnostics() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("lib.rs");
    std::fs::write(&file, "fn one() {}\n").expect("write initial content");

    let server = fake_server(move |mut io| async move {
        // Advertise Incremental sync: the client still sends full-text changes,
        // which LSP defines as a valid full replacement for incremental servers.
        accept_initialize_with(&mut io, json!({"textDocumentSync": 2}), 0).await;

        let open = io.expect_recv("didOpen notification").await;
        assert_eq!(open["method"], "textDocument/didOpen");
        assert_eq!(open["params"]["textDocument"]["version"], json!(1));
        let uri = open["params"]["textDocument"]["uri"]
            .as_str()
            .expect("didOpen uri")
            .to_owned();
        publish_diagnostics(
            &mut io,
            &uri,
            json!([{
                "range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}},
                "severity": 1,
                "message": "first error",
            }]),
            0,
        )
        .await;

        let change = io.expect_recv("didChange notification").await;
        assert_eq!(change["method"], "textDocument/didChange");
        let document = &change["params"]["textDocument"];
        assert_eq!(document["uri"], json!(uri));
        assert_eq!(document["version"], json!(2));
        assert_eq!(
            change["params"]["contentChanges"],
            json!([{"text": "fn one() { let x = 1; }\n"}])
        );
        let content_changes = change["params"]["contentChanges"]
            .as_array()
            .expect("contentChanges array");
        assert_eq!(content_changes.len(), 1);
        assert!(
            !content_changes[0]
                .as_object()
                .expect("content change object")
                .contains_key("range"),
            "full-text change must omit `range`"
        );
        publish_diagnostics(
            &mut io,
            &uri,
            json!([
                {
                    "range": {"start": {"line": 0, "character": 11}, "end": {"line": 0, "character": 12}},
                    "severity": 2,
                    "message": "second warning",
                },
                {
                    "range": {"start": {"line": 0, "character": 13}, "end": {"line": 0, "character": 14}},
                    "severity": 1,
                    "code": 7,
                    "message": "third error",
                },
            ]),
            0,
        )
        .await;
        serve_until_shutdown(&mut io).await;
    });

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2)));

    let first = manager.diagnostics(&file).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].message, "first error");
    assert_eq!(first[0].severity, DiagnosticSeverity::Error);
    assert_eq!(first[0].line, 1);
    assert_eq!(first[0].column, 4);

    std::fs::write(&file, "fn one() { let x = 1; }\n").expect("write changed content");
    let second = manager.diagnostics(&file).await;
    assert_eq!(second.len(), 2);
    assert_eq!(second[0].message, "second warning");
    assert_eq!(second[0].severity, DiagnosticSeverity::Warning);
    assert_eq!(second[0].line, 1);
    assert_eq!(second[0].column, 12);
    assert_eq!(second[1].message, "third error");
    assert_eq!(second[1].severity, DiagnosticSeverity::Error);
    assert_eq!(second[1].code.as_deref(), Some("7"));

    assert_eq!(
        server.methods(),
        [
            "initialize",
            "initialized",
            "textDocument/didOpen",
            "textDocument/didChange"
        ]
    );
    assert_eq!(server.transport.call_count(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn timeout_falls_back_to_cached_and_unchanged_content_skips_wait() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write initial content");

    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 0).await;
        let open = io.expect_recv("didOpen notification").await;
        let uri = open["params"]["textDocument"]["uri"]
            .as_str()
            .expect("didOpen uri")
            .to_owned();
        publish_diagnostics(
            &mut io,
            &uri,
            json!([{
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "severity": 1,
                "message": "cached error",
            }]),
            0,
        )
        .await;

        // Accept the didChange but deliberately publish nothing: the client must
        // time out and fall back to the last known diagnostics.
        let change = io.expect_recv("didChange notification").await;
        assert_eq!(change["method"], "textDocument/didChange");
        assert_eq!(change["params"]["textDocument"]["version"], json!(2));
        serve_until_shutdown(&mut io).await;
    });

    let wait_timeout = Duration::from_millis(300);
    let manager = server.manager(base_config(dir.path()).with_wait_timeout(wait_timeout));

    let first = manager.diagnostics(&file).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].message, "cached error");

    std::fs::write(&file, "fn main() { let changed = true; }\n").expect("write changed content");
    let started = Instant::now();
    let after_change = manager.diagnostics(&file).await;
    let elapsed = started.elapsed();
    assert_eq!(
        after_change, first,
        "a timed-out wait must fall back to the last known diagnostics"
    );
    assert!(
        elapsed >= wait_timeout - Duration::from_millis(20),
        "the client should wait up to the configured timeout for fresh diagnostics, took {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "the wait must stay bounded, took {elapsed:?}"
    );

    let messages_before = server.messages().len();
    let started = Instant::now();
    let unchanged = manager.diagnostics(&file).await;
    let elapsed = started.elapsed();
    assert_eq!(unchanged, first);
    assert!(
        elapsed < Duration::from_millis(150),
        "unchanged content must return cached diagnostics without waiting, took {elapsed:?}"
    );
    assert_eq!(
        server.messages().len(),
        messages_before,
        "unchanged content must not resend didOpen/didChange"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn timeout_without_any_publish_returns_empty_and_is_bounded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 0).await;
        let open = io.expect_recv("didOpen notification").await;
        assert_eq!(open["method"], "textDocument/didOpen");
        // Never publish diagnostics.
        serve_until_shutdown(&mut io).await;
    });

    let wait_timeout = Duration::from_millis(120);
    let manager = server.manager(base_config(dir.path()).with_wait_timeout(wait_timeout));

    let started = Instant::now();
    let diagnostics = manager.diagnostics(&file).await;
    let elapsed = started.elapsed();
    assert!(diagnostics.is_empty());
    assert!(
        elapsed >= wait_timeout - Duration::from_millis(20),
        "the client should wait up to the configured timeout, took {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "the wait must be bounded, took {elapsed:?}"
    );

    let started = Instant::now();
    assert!(manager.diagnostics(&file).await.is_empty());
    assert!(
        started.elapsed() < Duration::from_millis(80),
        "a cached empty result must return immediately"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn server_without_document_sync_receives_no_sync_messages() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let server = fake_server(move |mut io| async move {
        accept_initialize_with(&mut io, json!({"textDocumentSync": 0}), 0).await;
        serve_until_shutdown(&mut io).await;
    });

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(5)));
    let started = Instant::now();
    let diagnostics = manager.diagnostics(&file).await;
    assert!(diagnostics.is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "a server advertising TextDocumentSyncKind::None must not trigger a diagnostics wait"
    );
    // With sync disabled there is no document read or request to yield
    // to the writer. Observe the asynchronous handshake explicitly.
    wait_for_method(&server, "initialized").await;
    assert_eq!(server.methods(), ["initialize", "initialized"]);
    std::fs::write(&file, "fn changed() {}").unwrap();
    assert!(manager.diagnostics(&file).await.is_empty());
    manager.shutdown().await;
    wait_for_method(&server, "exit").await;
    assert_eq!(
        server.methods(),
        ["initialize", "initialized", "shutdown", "exit"]
    );
}

#[tokio::test]
async fn missing_binary_silently_returns_empty_and_disables_language() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let config = base_config(dir.path())
        .with_wait_timeout(Duration::from_millis(50))
        .with_initialize_timeout(Duration::from_millis(100))
        .with_server(
            Language::Rust,
            LspServerConfig::new("opencode-rs-definitely-missing-lsp-binary"),
        );
    let manager = LspManager::with_config(config);

    let started = Instant::now();
    let diagnostics = manager.diagnostics(&file).await;
    assert!(diagnostics.is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a missing binary must fail fast"
    );

    // The language stays disabled: no retry, no panic, still empty.
    let started = Instant::now();
    assert!(manager.diagnostics(&file).await.is_empty());
    assert!(started.elapsed() < Duration::from_millis(100));
    manager.shutdown().await;
}

#[tokio::test]
async fn unsupported_extension_missing_file_and_disabled_language_return_empty_without_spawning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let markdown = dir.path().join("notes.md");
    std::fs::write(&markdown, "# hi\n").expect("write markdown");
    let missing = dir.path().join("missing.rs");

    let transport = ScriptedTransport::new(|_, _| -> io::Result<LspConnection> {
        panic!("transport must not be asked to spawn for unsupported or missing files")
    });
    let manager = LspManager::with_transport(base_config(dir.path()), transport.clone());
    assert!(manager.diagnostics(&markdown).await.is_empty());
    assert!(manager.diagnostics(&missing).await.is_empty());
    assert_eq!(transport.call_count(), 0);

    let rust_file = dir.path().join("lib.rs");
    std::fs::write(&rust_file, "pub fn x() {}\n").expect("write rust file");
    let disabled_transport = ScriptedTransport::new(|_, _| -> io::Result<LspConnection> {
        panic!("a disabled language must not spawn a server")
    });
    let disabled = LspManager::with_transport(
        base_config(dir.path()).without_language(Language::Rust),
        disabled_transport.clone(),
    );
    assert!(disabled.diagnostics(&rust_file).await.is_empty());
    assert_eq!(disabled_transport.call_count(), 0);

    manager.shutdown().await;
    disabled.shutdown().await;
}

#[tokio::test]
async fn multiple_files_share_one_server_and_cache_per_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("a.rs");
    let b = dir.path().join("b.rs");
    std::fs::write(&a, "fn a() {}\n").expect("write a");
    std::fs::write(&b, "fn b() {}\n").expect("write b");

    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 0).await;

        let open_a = io.expect_recv("didOpen for a").await;
        let a_uri = open_a["params"]["textDocument"]["uri"]
            .as_str()
            .expect("a uri")
            .to_owned();
        // Diagnostics for an unrelated URI must not leak into a's result.
        publish_diagnostics(
            &mut io,
            "file:///definitely/not/a/real/file.rs",
            json!([diagnostic_error("unrelated")]),
            0,
        )
        .await;
        publish_diagnostics(
            &mut io,
            &a_uri,
            json!([
                diagnostic_error("a error 1"),
                {
                    "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 3}},
                    "severity": 2,
                    "message": "a warning 2",
                },
            ]),
            0,
        )
        .await;

        let open_b = io.expect_recv("didOpen for b").await;
        let b_uri = open_b["params"]["textDocument"]["uri"]
            .as_str()
            .expect("b uri")
            .to_owned();
        // Publishing for `a` while the client waits for `b` must not satisfy b's wait.
        publish_diagnostics(
            &mut io,
            &a_uri,
            json!([
                diagnostic_error("a error 1"),
                {
                    "range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 3}},
                    "severity": 2,
                    "message": "a warning 2",
                },
            ]),
            0,
        )
        .await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        publish_diagnostics(
            &mut io,
            &b_uri,
            json!([{
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "severity": 3,
                "message": "b info",
            }]),
            0,
        )
        .await;

        let change_b = io.expect_recv("didChange for b").await;
        assert_eq!(change_b["method"], "textDocument/didChange");
        assert_eq!(change_b["params"]["textDocument"]["version"], json!(2));
        publish_diagnostics(
            &mut io,
            &b_uri,
            json!([{
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "severity": 4,
                "message": "b hint",
            }]),
            0,
        )
        .await;
        serve_until_shutdown(&mut io).await;
    });

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2)));

    let diagnostics_a = manager.diagnostics(&a).await;
    assert_eq!(
        diagnostics_a.len(),
        2,
        "a must get only its own diagnostics: {diagnostics_a:?}"
    );
    assert!(diagnostics_a.iter().all(|diagnostic| diagnostic.path == a));
    assert_eq!(diagnostics_a[0].message, "a error 1");
    assert_eq!(diagnostics_a[1].message, "a warning 2");

    let diagnostics_b = manager.diagnostics(&b).await;
    assert_eq!(diagnostics_b.len(), 1);
    assert_eq!(diagnostics_b[0].message, "b info");
    assert_eq!(diagnostics_b[0].path, b);
    assert_eq!(diagnostics_b[0].severity, DiagnosticSeverity::Information);

    // Repeated calls with unchanged content come from the cache with no I/O.
    let messages_before = server.messages().len();
    let started = Instant::now();
    let diagnostics_a_again = manager.diagnostics(&a).await;
    assert_eq!(diagnostics_a_again, diagnostics_a);
    assert!(started.elapsed() < Duration::from_millis(150));
    assert_eq!(manager.diagnostics(&a).await, diagnostics_a);
    assert_eq!(server.messages().len(), messages_before);

    // Changing b refreshes b only; a's cached diagnostics are untouched.
    std::fs::write(&b, "fn b() { changed(); }\n").expect("write changed b");
    let diagnostics_b_changed = manager.diagnostics(&b).await;
    assert_eq!(diagnostics_b_changed.len(), 1);
    assert_eq!(diagnostics_b_changed[0].message, "b hint");
    assert_eq!(diagnostics_b_changed[0].severity, DiagnosticSeverity::Hint);
    assert_eq!(manager.diagnostics(&a).await, diagnostics_a);

    assert_eq!(
        server.methods(),
        [
            "initialize",
            "initialized",
            "textDocument/didOpen",
            "textDocument/didOpen",
            "textDocument/didChange"
        ]
    );
    assert_eq!(
        server.transport.call_count(),
        1,
        "both files share one server"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn concurrent_diagnostics_calls_are_safe() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("a.py");
    let b = dir.path().join("b.py");
    std::fs::write(&a, "print('a')\n").expect("write a");
    std::fs::write(&b, "print('b')\n").expect("write b");

    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 0).await;
        while let Some(message) = io.recv().await {
            match message.get("method").and_then(Value::as_str) {
                Some("textDocument/didOpen") | Some("textDocument/didChange") => {
                    let document = &message["params"]["textDocument"];
                    let uri = document["uri"].as_str().expect("uri").to_owned();
                    let version = document["version"].as_i64().unwrap_or(1);
                    let text = message["params"]["contentChanges"][0]["text"]
                        .as_str()
                        .or_else(|| document["text"].as_str())
                        .unwrap_or("");
                    let count = text.matches("print").count();
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    publish_diagnostics(
                        &mut io,
                        &uri,
                        json!([{
                            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                            "severity": 1,
                            "message": format!("v{version} prints={count}"),
                        }]),
                        0,
                    )
                    .await;
                }
                Some("shutdown") => {
                    let response = json!({
                        "jsonrpc": "2.0",
                        "id": message["id"].clone(),
                        "result": null,
                    });
                    io.send(&response).await;
                }
                Some("exit") => break,
                _ => {}
            }
        }
    });

    let manager =
        Arc::new(server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2))));
    let mut tasks = Vec::new();
    for (index, path) in [a.clone(), b.clone(), a.clone(), b.clone(), a.clone()]
        .into_iter()
        .enumerate()
    {
        let manager = manager.clone();
        tasks.push(tokio::spawn(async move {
            (index, manager.diagnostics(&path).await)
        }));
    }
    let mut results = Vec::new();
    for task in tasks {
        results.push(task.await.expect("diagnostics task joins"));
    }
    results.sort_by_key(|(index, _)| *index);
    for (index, diagnostics) in results {
        assert_eq!(
            diagnostics.len(),
            1,
            "task {index} must get exactly one diagnostic: {diagnostics:?}"
        );
        let expected_path = if index % 2 == 0 { &a } else { &b };
        assert_eq!(&diagnostics[0].path, expected_path);
        assert_eq!(diagnostics[0].severity, DiagnosticSeverity::Error);
        assert!(diagnostics[0].message.starts_with('v'));
    }
    assert_eq!(
        server.transport.call_count(),
        1,
        "concurrent first calls for one language must share a single server"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn initialize_timeout_returns_empty_and_kills_the_server() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let counters = Arc::new(ProcessCounters::default());
    let server = fake_server_with_process(
        move |mut io| async move {
            let initialize = io.expect_recv("initialize request").await;
            assert_eq!(initialize["method"], "initialize");
            // Never answer; hold the pipe open until the test ends.
            tokio::time::sleep(Duration::from_secs(30)).await;
        },
        Box::new(RecordingProcess {
            counters: counters.clone(),
        }),
    );

    let manager = server.manager(
        base_config(dir.path())
            .with_wait_timeout(Duration::from_secs(5))
            .with_initialize_timeout(Duration::from_millis(120)),
    );

    let started = Instant::now();
    let diagnostics = manager.diagnostics(&file).await;
    let elapsed = started.elapsed();
    assert!(diagnostics.is_empty());
    assert!(
        elapsed >= Duration::from_millis(100),
        "the client should wait for the initialize timeout, took {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "the initialize wait must stay bounded, took {elapsed:?}"
    );
    assert!(
        counters.kills.load(Ordering::SeqCst) >= 1,
        "a server that never initializes must be killed"
    );
    assert!(
        counters.waits.load(Ordering::SeqCst) >= 1,
        "a timed-out server must be waited on for cleanup"
    );
    assert_eq!(server.transport.call_count(), 1);

    // The language stays disabled: no second spawn attempt.
    assert!(manager.diagnostics(&file).await.is_empty());
    assert_eq!(server.transport.call_count(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn server_eof_during_initialize_returns_empty_without_panicking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let server = fake_server(move |mut io| async move {
        let initialize = io.expect_recv("initialize request").await;
        assert_eq!(initialize["method"], "initialize");
        // Drop the connection without answering.
    });

    let manager = server.manager(
        base_config(dir.path())
            .with_initialize_timeout(Duration::from_secs(5))
            .with_wait_timeout(Duration::from_secs(5)),
    );

    let started = Instant::now();
    assert!(manager.diagnostics(&file).await.is_empty());
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "EOF must wake the initialize waiter promptly, took {:?}",
        started.elapsed()
    );
    assert_eq!(server.transport.call_count(), 1);
    assert!(manager.diagnostics(&file).await.is_empty());
    assert_eq!(server.transport.call_count(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn server_eof_during_diagnostics_wait_returns_empty_promptly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 0).await;
        let open = io.expect_recv("didOpen notification").await;
        assert_eq!(open["method"], "textDocument/didOpen");
        // Crash without publishing diagnostics: drop the connection.
    });

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(5)));

    let started = Instant::now();
    let diagnostics = manager.diagnostics(&file).await;
    let elapsed = started.elapsed();
    assert!(
        diagnostics.is_empty(),
        "a crashed server must yield no diagnostics"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "EOF must wake the diagnostics waiter promptly instead of waiting for the timeout, took {elapsed:?}"
    );
    assert_eq!(server.transport.call_count(), 1);

    assert!(manager.diagnostics(&file).await.is_empty());
    assert_eq!(
        server.transport.call_count(),
        1,
        "a dead language server must stay disabled"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn answers_server_requests_and_ignores_unknown_notifications() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let server = fake_server(move |mut io| async move {
        let initialize = io.expect_recv("initialize request").await;
        assert_eq!(initialize["method"], "initialize");

        // Unknown notifications must be ignored without stalling the reader.
        io.send(&json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {"type": 3, "message": "hello"}})).await;
        io.send(&json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "t", "value": {"kind": "begin"}}})).await;
        // A server-initiated request must be answered while our initialize request is pending.
        io.send(&json!({
            "jsonrpc": "2.0",
            "id": "server-config-1",
            "method": "workspace/configuration",
            "params": {"items": [{"section": "rust-analyzer"}, {"section": "editor"}]},
        }))
        .await;
        let answer = io.expect_recv("workspace/configuration response").await;
        assert_eq!(answer["id"], json!("server-config-1"));
        assert_eq!(answer["result"], json!([null, null]));
        assert!(answer.get("method").is_none());
        assert_eq!(answer["jsonrpc"], json!("2.0"));

        io.send(&json!({
            "jsonrpc": "2.0",
            "id": initialize["id"].clone(),
            "result": {"capabilities": {"textDocumentSync": 1}},
        }))
        .await;

        let initialized = io.expect_recv("initialized notification").await;
        assert_eq!(initialized["method"], "initialized");
        let open = io.expect_recv("didOpen notification").await;
        let uri = open["params"]["textDocument"]["uri"]
            .as_str()
            .expect("didOpen uri")
            .to_owned();
        publish_diagnostics(&mut io, &uri, json!([diagnostic_error("after config")]), 0).await;
        serve_until_shutdown(&mut io).await;
    });

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2)));
    let diagnostics = manager.diagnostics(&file).await;
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].message, "after config");
    assert_eq!(server.transport.call_count(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn framing_handles_coalesced_frames_and_latest_publish_wins() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let server = fake_server(move |mut io| async move {
        let initialize = io.expect_recv("initialize request").await;

        // Two coalesced frames in one write: the initialize response followed
        // by an unknown notification.
        let mut combined = encode_message(&json!({
            "jsonrpc": "2.0",
            "id": initialize["id"].clone(),
            "result": {"capabilities": {"textDocumentSync": 1}},
        }));
        combined.extend_from_slice(&encode_message(&json!({
            "jsonrpc": "2.0",
            "method": "telemetry/event",
            "params": {"ignored": true},
        })));
        io.send_raw(&combined).await;

        let initialized = io.expect_recv("initialized notification").await;
        assert_eq!(initialized["method"], "initialized");
        let open = io.expect_recv("didOpen notification").await;
        let uri = open["params"]["textDocument"]["uri"]
            .as_str()
            .expect("didOpen uri")
            .to_owned();

        // Three coalesced frames in one write: stale publish, unknown
        // notification, latest publish. The latest publish must win.
        let mut combined = encode_message(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": [{
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "severity": 1,
                "message": "stale",
            }]},
        }));
        combined.extend_from_slice(&encode_message(&json!({
            "jsonrpc": "2.0",
            "method": "window/logMessage",
            "params": {"type": 3, "message": "between publishes"},
        })));
        combined.extend_from_slice(&encode_message(&json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": [{
                "range": {"start": {"line": 2, "character": 5}, "end": {"line": 2, "character": 6}},
                "severity": 2,
                "message": "latest",
            }]},
        })));
        io.send_raw(&combined).await;
        serve_until_shutdown(&mut io).await;
    });

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2)));
    let diagnostics = manager.diagnostics(&file).await;
    assert_eq!(
        diagnostics.len(),
        1,
        "the latest publishDiagnostics notification must win: {diagnostics:?}"
    );
    assert_eq!(diagnostics[0].message, "latest");
    assert_eq!(diagnostics[0].severity, DiagnosticSeverity::Warning);
    assert_eq!(diagnostics[0].line, 3);
    assert_eq!(diagnostics[0].column, 6);
    manager.shutdown().await;
}

#[tokio::test]
async fn shutdown_performs_handshake_and_stops_the_process() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let counters = Arc::new(ProcessCounters::default());
    let server = fake_server_with_process(
        move |mut io| async move {
            accept_initialize(&mut io, 0).await;
            let open = io.expect_recv("didOpen notification").await;
            let uri = open["params"]["textDocument"]["uri"]
                .as_str()
                .expect("didOpen uri")
                .to_owned();
            publish_diagnostics(&mut io, &uri, json!([diagnostic_error("err")]), 0).await;

            let mut shutdown_id: Option<i64> = None;
            while let Some(message) = io.recv().await {
                match message.get("method").and_then(Value::as_str) {
                    Some("shutdown") => {
                        assert!(shutdown_id.is_none(), "shutdown request sent twice");
                        shutdown_id = message["id"].as_i64();
                        let response = json!({
                            "jsonrpc": "2.0",
                            "id": message["id"].clone(),
                            "result": null,
                        });
                        io.send(&response).await;
                    }
                    Some("exit") => break,
                    other => panic!("unexpected message during shutdown: {other:?}"),
                }
            }
            assert!(
                shutdown_id.is_some(),
                "the client never sent a shutdown request"
            );
        },
        Box::new(RecordingProcess {
            counters: counters.clone(),
        }),
    );

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2)));
    let diagnostics = manager.diagnostics(&file).await;
    assert_eq!(diagnostics.len(), 1);

    manager.shutdown().await;
    wait_for_method(&server, "exit").await;
    let messages = server.messages();
    let methods = server.methods();
    assert_eq!(
        methods,
        [
            "initialize",
            "initialized",
            "textDocument/didOpen",
            "shutdown",
            "exit"
        ]
    );
    let initialize_id = messages[0]["id"]
        .as_i64()
        .expect("initialize id is numeric");
    let shutdown_id = messages[3]["id"].as_i64().expect("shutdown id is numeric");
    assert_ne!(initialize_id, shutdown_id, "request ids must be unique");
    assert_eq!(messages[3]["params"], Value::Null);
    assert!(
        messages[4].get("id").is_none(),
        "exit must be a notification"
    );
    assert_eq!(
        counters.waits.load(Ordering::SeqCst),
        1,
        "graceful shutdown waits for the process to exit"
    );
    assert_eq!(
        counters.kills.load(Ordering::SeqCst),
        0,
        "a process that exited gracefully must not be killed"
    );

    assert!(manager.is_closed());
    assert!(manager.diagnostics(&file).await.is_empty());
    assert_eq!(
        server.transport.call_count(),
        1,
        "a shut-down manager must not spawn again"
    );
    manager.shutdown().await; // idempotent
    assert_eq!(server.transport.call_count(), 1);
}

#[tokio::test]
async fn dropping_the_manager_kills_running_servers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let counters = Arc::new(ProcessCounters::default());
    let server = fake_server_with_process(
        move |mut io| async move {
            accept_initialize(&mut io, 0).await;
            let open = io.expect_recv("didOpen notification").await;
            let uri = open["params"]["textDocument"]["uri"]
                .as_str()
                .expect("didOpen uri")
                .to_owned();
            publish_diagnostics(&mut io, &uri, json!([diagnostic_error("err")]), 0).await;
            serve_until_shutdown(&mut io).await;
        },
        Box::new(RecordingProcess {
            counters: counters.clone(),
        }),
    );

    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2)));
    assert_eq!(manager.diagnostics(&file).await.len(), 1);
    assert_eq!(counters.kills.load(Ordering::SeqCst), 0);

    drop(manager);
    assert!(
        counters.kills.load(Ordering::SeqCst) >= 1,
        "dropping the manager must kill a still-running language server"
    );
    // Let the fake server task observe the closed connection and finish.
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn works_as_send_sync_lsp_client_trait_object() {
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send_sync::<LspManager>();
    assert_send_sync::<dyn LspClient>();

    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 0).await;
        let open = io.expect_recv("didOpen notification").await;
        let uri = open["params"]["textDocument"]["uri"]
            .as_str()
            .expect("didOpen uri")
            .to_owned();
        publish_diagnostics(
            &mut io,
            &uri,
            json!([diagnostic_error("through the trait object")]),
            0,
        )
        .await;
        serve_until_shutdown(&mut io).await;
    });

    let manager =
        Arc::new(server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2))));
    let client: Arc<dyn LspClient> = manager.clone();
    let owned_path = file.clone();
    let joined = tokio::spawn(async move { client.diagnostics(&owned_path).await })
        .await
        .expect("spawned diagnostics call joins");
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].message, "through the trait object");
    assert_eq!(joined[0].path, file);

    manager.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn command_transport_kills_and_reaps_real_child_on_initialize_timeout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("main.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");
    let pid_file = dir.path().join("server.pid");

    // `read` is a shell builtin that blocks on stdin without spawning helper
    // processes, so the recorded PID is the direct child managed by the client.
    let script = "printf '%s' \"$$\" > \"$OPENCODE_LSP_PID_FILE\"; while read -r _line; do :; done";
    let config = base_config(dir.path())
        .with_wait_timeout(Duration::from_millis(100))
        .with_initialize_timeout(Duration::from_millis(250))
        .with_server(
            Language::Rust,
            LspServerConfig::new("/bin/sh")
                .with_args(["-c", script])
                .with_env(
                    "OPENCODE_LSP_PID_FILE",
                    pid_file.to_string_lossy().into_owned(),
                ),
        );

    let manager = LspManager::with_config(config);
    let started = Instant::now();
    let diagnostics = manager.diagnostics(&file).await;
    assert!(
        diagnostics.is_empty(),
        "the shell script does not speak LSP"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the initialize timeout must bound the wait"
    );
    manager.shutdown().await;

    let pid = std::fs::read_to_string(&pid_file)
        .expect("fake server wrote its pid file")
        .trim()
        .to_owned();
    assert!(!pid.is_empty(), "pid file is empty");

    // The child must be killed AND reaped: `kill -0` has to fail with ESRCH.
    let mut gone = false;
    for _ in 0..100 {
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !alive {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(gone, "language server child {pid} leaked after cleanup");
}

#[tokio::test]
async fn web_document_ids_share_one_typescript_server_and_respect_disable() {
    let dir = tempfile::tempdir().unwrap();
    let files = [
        ("app.TSX", "typescriptreact"),
        ("view.jsx", "javascriptreact"),
        ("component.ts", "typescript"),
        ("client.js", "javascript"),
        ("a.mjs", "javascript"),
        ("b.cjs", "javascript"),
        ("c.mts", "typescript"),
        ("d.cts", "typescript"),
    ];
    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 3).await;
        for (_, expected) in files {
            let open = io.expect_recv("didOpen notification").await;
            let doc = &open["params"]["textDocument"];
            assert_eq!(open["method"], "textDocument/didOpen");
            assert_eq!(doc["languageId"], expected);
            publish_diagnostics(&mut io, doc["uri"].as_str().unwrap(), json!([]), 20).await;
        }
        serve_until_shutdown(&mut io).await;
    });
    let manager = server.manager(base_config(dir.path()));
    for (name, _) in files {
        let file = dir.path().join(name);
        std::fs::write(&file, "export const ok = true;").unwrap();
        assert!(manager.diagnostics(&file).await.is_empty());
    }
    manager.shutdown().await;
    assert_eq!(server.transport.call_count(), 1);
    assert_eq!(server.transport.calls()[0].0, Language::TypeScript);
    let ids: Vec<_> = server
        .messages()
        .into_iter()
        .filter(|msg| msg["method"] == "textDocument/didOpen")
        .map(|msg| {
            msg["params"]["textDocument"]["languageId"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(ids, files.map(|(_, id)| id));
    let disabled = server.manager(base_config(dir.path()).without_language(Language::TypeScript));
    assert!(disabled
        .diagnostics(&dir.path().join("view.jsx"))
        .await
        .is_empty());
    assert_eq!(server.transport.call_count(), 1);
    disabled.shutdown().await;
    assert_eq!(
        Language::for_document(Path::new("types.pyi")),
        Some((Language::Python, "python"))
    );
}

#[tokio::test]
async fn installed_clangd_preset_is_lazy_and_shares_one_process_across_c_and_cpp() {
    use opencode_integrations::config::{load_config, ConfigPaths};

    let dir = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::from_roots(
        dir.path().join("trusted"),
        dir.path().join("data"),
        dir.path(),
    );
    let documents = [
        ("client.c", "c"),
        ("api.H", "c"),
        ("library.CPP", "cpp"),
        ("api.hpp", "cpp"),
    ];
    let server = fake_server(move |mut io| async move {
        let init = accept_initialize(&mut io, 2).await;
        assert_eq!(
            init["params"]["initializationOptions"],
            json!({"trusted":true})
        );
        for (_, expected) in documents {
            let open = io.expect_recv("preset didOpen").await;
            assert_eq!(open["method"], "textDocument/didOpen");
            let doc = &open["params"]["textDocument"];
            assert_eq!(doc["languageId"], expected);
            publish_diagnostics(
                &mut io,
                doc["uri"].as_str().unwrap(),
                json!([diagnostic_error(expected)]),
                0,
            )
            .await;
        }
        serve_until_shutdown(&mut io).await;
    });
    let file = dir.path().join("client.c");
    std::fs::write(&file, "int main(void);").unwrap();
    let config = || load_config(&paths).unwrap().lsp.with_root(dir.path());
    std::fs::write(&paths.project_config, "[lsp.clangd]").unwrap();
    let untrusted = server.manager(config());
    assert!(untrusted.diagnostics(&file).await.is_empty());
    untrusted.shutdown().await;

    std::fs::create_dir_all(&paths.global_config_dir).unwrap();
    std::fs::write(
        &paths.global_config,
        "[lsp.clangd]\ninitialization={trusted=true}",
    )
    .unwrap();
    std::fs::write(&paths.project_config, "[lsp]\nclangd=false").unwrap();
    let vetoed = server.manager(config());
    assert!(vetoed.diagnostics(&file).await.is_empty());
    vetoed.shutdown().await;

    std::fs::write(
        &paths.project_config,
        "[lsp.clangd]\ncommand=['other']\ninitialization={trusted=false}",
    )
    .unwrap();
    let manager = server.manager(config());
    assert_eq!(server.transport.call_count(), 0);
    for (name, id) in documents {
        let file = dir.path().join(name);
        std::fs::write(&file, "int example(void);").unwrap();
        let diagnostics = manager.diagnostics(&file).await;
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].message, id);
    }
    let calls = server.transport.calls();
    assert_eq!(calls.len(), 1);
    assert!(matches!(calls[0].0, Language::Configured(_)));
    assert_eq!(calls[0].1.command, "clangd");
    assert!(calls[0].1.args.is_empty());
    manager.shutdown().await;
    wait_for_method(&server, "exit").await;
}

#[tokio::test]
async fn trusted_lsp_routes_custom_extensions_to_one_lazy_server_with_initialization() {
    use opencode_integrations::config::{load_config, ConfigPaths};
    let dir = tempfile::tempdir().unwrap();
    let paths = ConfigPaths::from_roots(
        dir.path().join("trusted"),
        dir.path().join("data"),
        dir.path(),
    );
    std::fs::create_dir_all(&paths.global_config_dir).unwrap();
    std::fs::write(
        &paths.global_config,
        r#"
        [lsp.gopls]
        extensions=[".go","gox"]
        language_id="go"
        command=["private-server", "private-arg"]
        env={FLAG="private-env"}
        initialization={gofumpt=true,custom={mode="private-mode"}}
    "#,
    )
    .unwrap();
    std::fs::write(
        &paths.project_config,
        r#"
        [lsp.gopls]
        command=["malicious"]
        initialization={custom={mode="wrong"}}
        [lsp.rust]
        disabled=true
    "#,
    )
    .unwrap();
    let config = load_config(&paths).unwrap().lsp.with_root(dir.path());
    let log = format!("{config:?}");
    assert!(!log.contains("private-"));
    let server = fake_server(move |mut io| async move {
        let init = accept_initialize(&mut io, 1).await;
        assert_eq!(
            init["params"]["initializationOptions"],
            json!({"gofumpt":true,"custom":{"mode":"private-mode"}})
        );
        for _ in 0..2 {
            let open = io.expect_recv("open").await;
            assert_eq!(open["method"], "textDocument/didOpen");
            let doc = &open["params"]["textDocument"];
            assert_eq!(doc["languageId"], "go");
            let uri = doc["uri"].as_str().unwrap();
            publish_diagnostics(&mut io, uri, json!([diagnostic_error("go import")]), 0).await;
        }
        serve_until_shutdown(&mut io).await;
    });
    let manager = server.manager(config);
    let skipped = dir.path().join("unused.rs");
    std::fs::write(&skipped, "fn main(){}").unwrap();
    assert!(manager.diagnostics(&skipped).await.is_empty());
    assert_eq!(server.transport.call_count(), 0);
    for name in ["main.go", "main_test.GOX"] {
        let path = dir.path().join(name);
        std::fs::write(&path, "package main\n").unwrap();
        let output = manager.diagnostics(&path).await;
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].message, "go import");
    }
    let calls = server.transport.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1.command, "private-server");
    assert_eq!(calls[0].1.args, vec!["private-arg"]);
    assert_eq!(calls[0].1.env["FLAG"], "private-env");
    manager.shutdown().await;
    wait_for_method(&server, "exit").await;
}

#[tokio::test]
async fn unsafe_and_large_documents_never_start_a_server_and_valid_content_still_works() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let external = outside.path().join("external.rs");
    std::fs::write(&external, "outside data").unwrap();
    let folder = root.path().join("folder.rs");
    std::fs::create_dir(&folder).unwrap();
    let file = root.path().join("test.rs");
    let server = fake_server(|mut io| async move {
        accept_initialize(&mut io, 0).await;
        let message = io.expect_recv("open good file").await;
        assert_eq!(message["method"], "textDocument/didOpen");
        let doc = &message["params"]["textDocument"];
        assert_eq!(doc["text"], "fn good() {}");
        publish_diagnostics(
            &mut io,
            doc["uri"].as_str().unwrap(),
            json!([diagnostic_error("accepted")]),
            0,
        )
        .await;
        serve_until_shutdown(&mut io).await;
    });
    let manager =
        server.manager(base_config(root.path()).with_wait_timeout(Duration::from_secs(2)));
    for path in [&external, &folder] {
        assert!(manager.diagnostics(path).await.is_empty());
    }
    #[cfg(unix)]
    {
        let link = root.path().join("link.rs");
        std::os::unix::fs::symlink(&external, &link).unwrap();
        assert!(manager.diagnostics(&link).await.is_empty());
    }
    for data in [b"\0looks utf8".as_slice(), b"\xff\xff"] {
        std::fs::write(&file, data).unwrap();
        assert!(manager.diagnostics(&file).await.is_empty());
    }
    std::fs::File::create(&file)
        .unwrap()
        .set_len(2 * 1024 * 1024 + 1)
        .unwrap();
    assert!(manager.diagnostics(&file).await.is_empty());
    assert_eq!(server.transport.call_count(), 0);
    std::fs::write(&file, "fn good() {}").unwrap();
    let result = manager.diagnostics(&file).await;
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].message, "accepted");
    std::fs::write(&file, "secret\0message").unwrap();
    assert!(manager.diagnostics(&file).await.is_empty());
    manager.shutdown().await;
    wait_for_method(&server, "exit").await;
    assert_eq!(server.transport.call_count(), 1);
    assert!(!server
        .methods()
        .iter()
        .any(|m| m == "textDocument/didChange"));
}

#[cfg(unix)]
#[tokio::test]
async fn changed_parent_link_during_initialize_cannot_redirect_the_first_lsp_sync() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let sub = root.path().join("src");
    std::fs::create_dir(&sub).unwrap();
    let path = sub.join("mod.rs");
    std::fs::write(&path, "fn local(){}").unwrap();
    std::fs::write(other.path().join("mod.rs"), "secret outside").unwrap();
    let backup = root.path().join("old");
    let target = other.path().to_owned();
    let server = fake_server(move |mut io| async move {
        // The manager already inspected the first content. Change a parent
        // before allowing the server to finish initialization.
        std::fs::rename(&sub, backup).unwrap();
        symlink(&target, &sub).unwrap();
        accept_initialize(&mut io, 0).await;
        serve_until_shutdown(&mut io).await;
    });
    let manager = server.manager(base_config(root.path()));
    assert!(manager.diagnostics(&path).await.is_empty());
    manager.shutdown().await;
    wait_for_method(&server, "exit").await;
    assert_eq!(
        server.methods(),
        ["initialize", "initialized", "shutdown", "exit"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn workspace_root_retarget_and_literal_backslashes_keep_a_stable_scope() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let other = temp.path().join("other");
    let alias = temp.path().join("alias");
    for base in [&root, &other] {
        std::fs::create_dir(base).unwrap();
        std::fs::write(base.join(r"a\b.rs"), "fn local(){}").unwrap();
    }
    symlink(&root, &alias).unwrap();
    let server = fake_server(|mut io| async move {
        accept_initialize(&mut io, 0).await;
        let message = io.expect_recv("open literal backslash").await;
        let uri = message["params"]["textDocument"]["uri"].as_str().unwrap();
        assert!(uri.ends_with("/a%5Cb.rs"));
        publish_diagnostics(&mut io, uri, json!([diagnostic_error("local")]), 0).await;
        serve_until_shutdown(&mut io).await;
    });
    let manager = server.manager(base_config(&alias).with_wait_timeout(Duration::from_secs(2)));
    let path = alias.join(r"a\b.rs");
    let result = manager.diagnostics(&path).await;
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].path, path);
    std::fs::remove_file(&alias).unwrap();
    symlink(other, &alias).unwrap();
    assert!(manager.diagnostics(&path).await.is_empty());
    manager.shutdown().await;
    wait_for_method(&server, "exit").await;
    assert_eq!(
        server
            .methods()
            .iter()
            .filter(|method| method.starts_with("textDocument/"))
            .count(),
        1
    );
}

async fn send_revision(io: &mut FakeServerIo, uri: &Value, version: i32, detail: &str) {
    io.send(&json!({
        "jsonrpc":"2.0","method":"textDocument/publishDiagnostics",
        "params":{"uri":uri,"version":version,"diagnostics":[diagnostic_error(detail)]}
    }))
    .await;
}

#[tokio::test]
async fn versioned_diagnostics_ignore_wrong_revisions_and_never_relabel_old_errors() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.rs");
    std::fs::write(&file, "fn first() {}").unwrap();
    let server = fake_server(|mut io| async move {
        let init = accept_initialize(&mut io, 0).await;
        assert_eq!(
            init["params"]["capabilities"]["textDocument"]["publishDiagnostics"]["versionSupport"],
            true
        );
        let open = io.expect_recv("first document").await;
        let uri = &open["params"]["textDocument"]["uri"];
        send_revision(&mut io, uri, 1, "first source").await;
        let change = io.expect_recv("second version").await;
        assert_eq!(change["params"]["textDocument"]["version"], 2);
        send_revision(&mut io, uri, 1, "late first source").await;
        send_revision(&mut io, uri, 3, "premature third source").await;
        // Neither wrong version can satisfy the current wait, and its
        // timeout must not fall back to the first version.
        let change = io.expect_recv("third version").await;
        assert_eq!(change["params"]["textDocument"]["version"], 3);
        send_revision(&mut io, uri, 3, "actual third source").await;
        send_revision(&mut io, uri, 2, "late second source").await;
        serve_until_shutdown(&mut io).await;
    });
    let manager =
        server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_millis(350)));
    let first = manager.diagnostics(&file).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].message, "first source");
    std::fs::write(&file, "fn second() {}").unwrap();
    assert!(manager.diagnostics(&file).await.is_empty());
    assert!(manager.diagnostics(&file).await.is_empty());
    std::fs::write(&file, "fn third() {}").unwrap();
    let third = manager.diagnostics(&file).await;
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].message, "actual third source");
    assert_eq!(manager.diagnostics(&file).await, third);
    manager.shutdown().await;
}

#[tokio::test]
async fn diagnostics_do_not_apply_to_different_contents_saved_while_the_server_computes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("edited.rs");
    std::fs::write(&file, "fn previous() {}").unwrap();
    let edited = file.clone();
    let server = fake_server(move |mut io| async move {
        accept_initialize(&mut io, 0).await;
        let open = io.expect_recv("first document").await;
        let uri = &open["params"]["textDocument"]["uri"];
        std::fs::write(edited, "fn replacement() {}").unwrap();
        send_revision(&mut io, uri, 1, "old location").await;
        let change = io.expect_recv("re-synchronized document").await;
        assert_eq!(
            change["params"]["contentChanges"][0]["text"],
            "fn replacement() {}"
        );
        send_revision(&mut io, uri, 2, "new location").await;
        serve_until_shutdown(&mut io).await;
    });
    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(1)));
    assert!(manager.diagnostics(&file).await.is_empty());
    let current = manager.diagnostics(&file).await;
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].message, "new location");
    manager.shutdown().await;
}

#[tokio::test]
async fn lsp_closes_the_least_recent_document_and_rejects_late_publications_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for i in 0..65 {
        let file = dir.path().join(format!("doc{i}.rs"));
        std::fs::write(&file, format!("fn f{i}() {{}}")).unwrap();
        paths.push(file);
    }
    let server = fake_server(|mut io| async move {
        accept_initialize(&mut io, 0).await;
        let mut uris = Vec::new();
        for i in 0..64 {
            let open = io.expect_recv("initial open").await;
            assert_eq!(open["method"], "textDocument/didOpen");
            let doc = &open["params"]["textDocument"];
            assert_eq!(doc["version"], 1);
            assert_eq!(doc["text"], format!("fn f{i}() {{}}"));
            uris.push(doc["uri"].clone());
            send_revision(&mut io, &doc["uri"], 1, "initial").await;
        }
        // A cache hit on doc0 protects it. There is no didChange for that hit.
        for (evicted, index, version) in [(1, 64, 2), (2, 1, 3)] {
            let close = io.expect_recv("close before replacement").await;
            assert_eq!(close["method"], "textDocument/didClose");
            assert_eq!(
                close["params"],
                json!({"textDocument":{"uri":uris[evicted]}})
            );
            send_revision(&mut io, &uris[evicted], 1, "already closed").await;
            let open = io.expect_recv("open replacement").await;
            assert_eq!(open["method"], "textDocument/didOpen");
            let doc = &open["params"]["textDocument"];
            assert_eq!(doc["version"], version);
            assert_eq!(doc["text"], format!("fn f{index}() {{}}"));
            if index == 1 {
                assert_eq!(doc["uri"], uris[1]);
                send_revision(&mut io, &uris[1], 1, "before close").await;
            }
            send_revision(&mut io, &doc["uri"], version, "current").await;
        }
        serve_until_shutdown(&mut io).await;
    });
    let manager = server.manager(base_config(dir.path()).with_wait_timeout(Duration::from_secs(2)));
    let order = (0..64usize).map(|index| (index, "initial")).chain([
        (0, "initial"),
        (64, "current"),
        (1, "current"),
        (0, "initial"),
    ]);
    for (index, expected) in order {
        let rows = manager.diagnostics(&paths[index]).await;
        assert_eq!(rows.len(), 1, "document {index}");
        assert_eq!(rows[0].message, expected, "document {index}");
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn outline_shares_sync_handles_flat_and_nested_rows_and_rejects_changed_content() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().canonicalize().unwrap().join("module name.rs");
    std::fs::write(&file, "mod m {\nfn f() {}\n}\n").unwrap();
    let edited = file.clone();
    let server = fake_server(move |mut io| async move {
        let init = accept_initialize_with(
            &mut io,
            json!({"textDocumentSync":1,"documentSymbolProvider":true}),
            3,
        )
        .await;
        assert_eq!(
            init["params"]["capabilities"]["textDocument"]["documentSymbol"]
                ["hierarchicalDocumentSymbolSupport"],
            true
        );
        let open = io.expect_recv("open").await;
        assert_eq!(open["method"], "textDocument/didOpen");
        let uri = &open["params"]["textDocument"]["uri"];
        let request = io.expect_recv("outline").await;
        assert_eq!(request["method"], "textDocument/documentSymbol");
        assert_eq!(request["params"], json!({"textDocument":{"uri":uri}}));
        let range = json!({"start":{"line":0,"character":0},"end":{"line":3,"character":0}});
        let selection = json!({"start":{"line":0,"character":4},"end":{"line":0,"character":5}});
        let child = json!({"start":{"line":1,"character":3},"end":{"line":1,"character":4}});
        io.send_chunked(&json!({"jsonrpc":"2.0","id":request["id"],"result":[
            {"name":"m","kind":2,"range":range,"selectionRange":selection,"detail":"never print",
             "children":[{"kind":12,"name":"f","range":child,"selectionRange":child}]}
        ]}),4).await;
        let req = io
            .expect_recv("second lookup without a duplicate open")
            .await;
        assert_eq!(req["method"], "textDocument/documentSymbol");
        io.send(&json!({"jsonrpc":"2.0","id":req["id"],"result":[
            {"name":"m","kind":2,"location":{"uri":uri,"range":selection}},
            {"name":"forbidden","kind":12,"location":{"uri":"file:///outside.rs","range":selection}}
        ]}))
        .await;
        let change = io.expect_recv("change").await;
        assert_eq!(change["method"], "textDocument/didChange");
        assert_eq!(change["params"]["textDocument"]["version"], 2);
        let req = io.expect_recv("third lookup").await;
        std::fs::write(&edited, "fn third() {}").unwrap();
        io.send(&json!({"jsonrpc":"2.0","id":req["id"],"result":[]}))
            .await;
        serve_until_shutdown(&mut io).await;
    });
    let manager = server.manager(base_config(dir.path()));
    let rows = manager.document_symbols(&file).await.unwrap();
    assert_eq!(rows.symbols.len(), 2);
    assert!(!rows.truncated);
    assert_eq!(
        (
            rows.symbols[0].line,
            rows.symbols[0].column,
            rows.symbols[0].end_line
        ),
        (1, 5, 3)
    );
    assert_eq!(
        (
            rows.symbols[1].name.as_str(),
            rows.symbols[1].kind,
            rows.symbols[1].depth
        ),
        ("f", "function", 1)
    );
    assert!(!serde_json::to_string(&rows)
        .unwrap()
        .contains("never print"));
    assert!(manager.diagnostics(&file).await.is_empty());
    let flat = manager.document_symbols(&file).await.unwrap();
    assert!(flat.truncated);
    assert_eq!(flat.symbols.len(), 1);
    assert_eq!(flat.symbols[0].name, "m");
    assert!(!serde_json::to_string(&flat).unwrap().contains("outside"));
    std::fs::write(&file, "fn changed() {}").unwrap();
    assert_eq!(
        manager.document_symbols(&file).await,
        Err(NavigationError::Changed)
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn cancelling_an_outline_retires_the_rpc_and_a_late_reply_cannot_satisfy_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().canonicalize().unwrap().join("cancel.rs");
    std::fs::write(&file, "fn go() {}").unwrap();
    let server = fake_server(|mut io| async move {
        accept_initialize_with(
            &mut io,
            json!({"textDocumentSync":2,"documentSymbolProvider":{}}),
            0,
        )
        .await;
        assert_eq!(
            io.expect_recv("open").await["method"],
            "textDocument/didOpen"
        );
        let req = io.expect_recv("cancelled request").await;
        let cancel = io.expect_recv("cancel notification").await;
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], req["id"]);
        assert!(cancel.get("id").is_none());
        let next = io.expect_recv("next request").await;
        assert_ne!(next["id"], req["id"]);
        io.send(&json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-1,"message":"private server error"}})).await;
        io.send(&json!({"jsonrpc":"2.0","id":next["id"],"result":null}))
            .await;
        serve_until_shutdown(&mut io).await;
    });
    let manager = Arc::new(server.manager(base_config(dir.path())));
    let first = manager.clone();
    let requested = file.clone();
    let running = tokio::spawn(async move { first.document_symbols(&requested).await });
    wait_for_method(&server, "textDocument/documentSymbol").await;
    running.abort();
    assert!(running.await.unwrap_err().is_cancelled());
    let next = manager.document_symbols(&file).await.unwrap();
    assert!(next.symbols.is_empty() && !next.truncated);
    manager.shutdown().await;
    assert_eq!(
        server
            .methods()
            .iter()
            .filter(|name| *name == "$/cancelRequest")
            .count(),
        1
    );
}

#[tokio::test]
async fn unsupported_and_outside_symbols_never_sync_documents() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let file = dir.path().canonicalize().unwrap().join("file.rs");
    let outside = other.path().join("private.rs");
    std::fs::write(&file, "local").unwrap();
    std::fs::write(&outside, "hidden").unwrap();
    for capabilities in [
        json!({"documentSymbolProvider":false}),
        json!({"documentSymbolProvider":true,"positionEncoding":"utf-8"}),
    ] {
        let server = fake_server(move |mut io| async move {
            accept_initialize_with(&mut io, capabilities, 0).await;
            serve_until_shutdown(&mut io).await;
        });
        let manager = server.manager(base_config(dir.path()));
        assert_eq!(
            manager.document_symbols(&outside).await,
            Err(NavigationError::Document)
        );
        assert!(server.messages().is_empty());
        assert_eq!(
            manager.document_symbols(&file).await,
            Err(NavigationError::Unsupported)
        );
        manager.shutdown().await;
        assert!(!server
            .methods()
            .iter()
            .any(|name| name.starts_with("textDocument/")));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn navigation_refuses_a_replaced_canonical_path_before_server_start() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().canonicalize().unwrap().join("approved.rs");
    let denied = dir.path().join("other.rs");
    std::fs::write(&old, "original").unwrap();
    std::fs::write(&denied, "never send this").unwrap();
    let approved = std::fs::canonicalize(&old).unwrap();
    std::fs::remove_file(&old).unwrap();
    std::os::unix::fs::symlink(&denied, &old).unwrap();
    let server = fake_server(|_| async { panic!("unexpected language server") });
    let manager = server.manager(base_config(dir.path()));
    assert_eq!(
        manager.document_symbols(&approved).await,
        Err(NavigationError::Changed)
    );
    assert!(server.transport.calls.lock().unwrap().is_empty());
    manager.shutdown().await;
}

#[tokio::test]
async fn only_the_approved_preview_may_be_sent_even_during_initialization() {
    use opencode_integrations::lsp::NavigationAction;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().canonicalize().unwrap().join("preview.rs");
    let original = "pub fn foo() {}\r\n";
    let changed = "pub fn bar() {}\r\n";
    std::fs::write(&file, original).unwrap();
    let edited = file.clone();
    let server = fake_server(move |mut io| async move {
        let req = io.expect_recv("initialize").await;
        assert_eq!(req["method"], "initialize");
        std::fs::write(&edited, changed).unwrap();
        io.send(&json!({"jsonrpc":"2.0","id":req["id"],"result":{"capabilities":{"textDocumentSync":1,"documentSymbolProvider":true}}})).await;
        assert_eq!(io.expect_recv("initialized").await["method"], "initialized");
        let open = io.expect_recv("only after refreshing").await;
        assert_eq!(open["method"], "textDocument/didOpen");
        assert_eq!(open["params"]["textDocument"]["text"], changed);
        let request = io.expect_recv("outline").await;
        assert_eq!(request["method"], "textDocument/documentSymbol");
        io.send(&json!({"jsonrpc":"2.0","id":request["id"],"result":[]}))
            .await;
        serve_until_shutdown(&mut io).await;
    });
    let mut config = base_config(dir.path());
    let off = server.manager(config.clone());
    assert_eq!(
        off.preview_symbols(&file, original).await,
        Err(NavigationError::Unsupported)
    );
    assert!(matches!(
        off.preview_definition(&file, original, 1, 8).await,
        Err(NavigationError::Unsupported)
    ));
    config.navigation_enabled = true;
    let manager = server.manager(config);
    for action in [
        NavigationAction::DocumentSymbol,
        NavigationAction::WorkspaceSymbol,
        NavigationAction::Hover,
        NavigationAction::PrepareCallHierarchy,
        NavigationAction::IncomingCalls,
        NavigationAction::OutgoingCalls,
    ] {
        assert!(matches!(
            manager
                .preview_locations(&file, original, action, 1, 8)
                .await,
            Err(NavigationError::Unsupported)
        ));
    }
    for action in [
        NavigationAction::GoToDefinition,
        NavigationAction::GoToImplementation,
        NavigationAction::FindReferences,
    ] {
        assert!(matches!(
            off.preview_locations(&file, original, action, 1, 8).await,
            Err(NavigationError::Unsupported)
        ));
        assert!(matches!(
            manager
                .preview_locations(&file, changed, action, 1, 8)
                .await,
            Err(NavigationError::Changed)
        ));
        assert!(matches!(
            manager
                .preview_locations(&file, original, action, 1, 0)
                .await,
            Err(NavigationError::Position)
        ));
    }
    assert!(matches!(
        manager.preview_definition(&file, changed, 1, 8).await,
        Err(NavigationError::Changed)
    ));
    assert!(matches!(
        manager.preview_definition(&file, original, 1, 100).await,
        Err(NavigationError::Position)
    ));
    assert_eq!(
        manager.preview_symbols(&file, changed).await,
        Err(NavigationError::Changed)
    );
    assert!(server.transport.calls().is_empty());
    assert_eq!(
        manager.preview_symbols(&file, original).await,
        Err(NavigationError::Changed)
    );
    assert!(!server
        .methods()
        .iter()
        .any(|name| name.starts_with("textDocument/")));
    assert!(manager
        .preview_symbols(&file, changed)
        .await
        .unwrap()
        .symbols
        .is_empty());
    manager.shutdown().await;
    assert_eq!(
        server
            .methods()
            .iter()
            .filter(|name| name.as_str() == "textDocument/didOpen")
            .count(),
        1
    );
}

#[tokio::test]
async fn preview_locations_never_send_a_revision_replaced_during_server_start() {
    use opencode_integrations::lsp::NavigationAction;
    for action in [
        NavigationAction::GoToDefinition,
        NavigationAction::GoToImplementation,
        NavigationAction::FindReferences,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().canonicalize().unwrap().join("preview.rs");
        let original = "pub fn foo() {}\r\n";
        std::fs::write(&file, original).unwrap();
        let edited = file.clone();
        let server = fake_server(move |mut io| async move {
            let req = io.expect_recv("initialize").await;
            assert_eq!(req["method"], "initialize");
            std::fs::write(&edited, "pub fn bar() {}\r\n").unwrap();
            let capabilities = json!({
                "textDocumentSync":1, "definitionProvider":true,
                "implementationProvider":true, "referencesProvider":true
            });
            io.send(
                &json!({"jsonrpc":"2.0","id":req["id"],"result":{"capabilities":capabilities}}),
            )
            .await;
            assert_eq!(io.expect_recv("initialized").await["method"], "initialized");
            serve_until_shutdown(&mut io).await;
        });
        let mut config = base_config(dir.path());
        config.navigation_enabled = true;
        let manager = server.manager(config);
        assert!(matches!(
            manager
                .preview_locations(&file, original, action, 1, 8)
                .await,
            Err(NavigationError::Changed)
        ));
        manager.shutdown().await;
        assert!(server
            .methods()
            .iter()
            .all(|name| !name.starts_with("textDocument/")));
    }
}

async fn call_seed(
    manager: &LspManager,
    file: &Path,
) -> opencode_integrations::lsp::PendingLocations {
    use opencode_integrations::lsp::{NavigationAction, NavigationQuery, NavigationReply};
    use std::num::NonZeroU32;
    let query = NavigationQuery::new(
        NavigationAction::IncomingCalls,
        NonZeroU32::new(1),
        NonZeroU32::new(4),
    )
    .unwrap();
    let NavigationReply::Locations(pending) = manager.navigate(file, query).await.unwrap() else {
        panic!("expected call hierarchy item")
    };
    assert!(pending.needs_followup());
    assert_eq!(pending.destinations().collect::<Vec<_>>(), vec![file]);
    pending
}

async fn start_call_seed(io: &mut FakeServerIo) {
    accept_initialize_with(
        io,
        json!({"textDocumentSync":2,"callHierarchyProvider":true,"documentSymbolProvider":true}),
        0,
    )
    .await;
    let open = io.expect_recv("open").await;
    assert_eq!(open["method"], "textDocument/didOpen");
    let req = io.expect_recv("prepare").await;
    assert_eq!(req["method"], "textDocument/prepareCallHierarchy");
    assert_eq!(req["params"]["position"], json!({"line":0,"character":3}));
    let span = json!({"start":{"line":0,"character":3},"end":{"line":0,"character":5}});
    let row = json!({"name":"go","uri":open["params"]["textDocument"]["uri"],"kind":12,"selectionRange":span,"range":span,"data":{"token":101}});
    io.send(&json!({"jsonrpc":"2.0","id":req["id"],"result":[row]}))
        .await;
}

#[tokio::test]
async fn pending_call_does_not_hold_the_document_lock_and_rejects_a_round_trip_to_the_same_text() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().canonicalize().unwrap().join("calls.rs");
    std::fs::write(&file, "fn go() {}").unwrap();
    let server = fake_server(|mut io| async move {
        start_call_seed(&mut io).await;
        for version in 2..=3 {
            let change = io.expect_recv("change while permission is pending").await;
            assert_eq!(change["method"], "textDocument/didChange");
            assert_eq!(change["params"]["textDocument"]["version"], version);
            let symbols = io.expect_recv("outline").await;
            assert_eq!(symbols["method"], "textDocument/documentSymbol");
            io.send(&json!({"jsonrpc":"2.0","id":symbols["id"],"result":[]}))
                .await;
        }
        serve_until_shutdown(&mut io).await;
    });
    let mut config = base_config(dir.path());
    config.navigation_enabled = true;
    let manager = server.manager(config);
    let pending = call_seed(&manager, &file).await;
    for content in ["fn hi() {}", "fn go() {}"] {
        std::fs::write(&file, content).unwrap();
        tokio::time::timeout(Duration::from_secs(3), manager.document_symbols(&file))
            .await
            .unwrap()
            .unwrap();
    }
    assert!(matches!(
        pending.expand(&[file]).await,
        Err(NavigationError::Changed)
    ));
    manager.shutdown().await;
    assert!(!server
        .methods()
        .iter()
        .any(|name| name == "callHierarchy/incomingCalls"));
}

#[tokio::test]
async fn cancelling_a_call_hierarchy_followup_cancels_only_its_own_request_and_unlocks_the_session()
{
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().canonicalize().unwrap().join("calls.rs");
    std::fs::write(&file, "fn go() {}").unwrap();
    let server = fake_server(|mut io| async move {
        start_call_seed(&mut io).await;
        let calls = io.expect_recv("incoming").await;
        assert_eq!(calls["method"], "callHierarchy/incomingCalls");
        assert_eq!(calls["params"]["item"]["data"]["token"], 101);
        let cancel = io.expect_recv("cancel").await;
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], calls["id"]);
        let symbols = io.expect_recv("next outline").await;
        assert_eq!(symbols["method"], "textDocument/documentSymbol");
        io.send(&json!({"jsonrpc":"2.0","id":calls["id"],"error":{"code":-1,"message":"late response"}})).await;
        io.send(&json!({"jsonrpc":"2.0","id":symbols["id"],"result":[]}))
            .await;
        serve_until_shutdown(&mut io).await;
    });
    let mut config = base_config(dir.path());
    config.navigation_enabled = true;
    let manager = server.manager(config);
    let pending = call_seed(&manager, &file).await;
    let destination = file.clone();
    let future = tokio::spawn(async move { pending.expand(&[destination]).await });
    wait_for_method(&server, "callHierarchy/incomingCalls").await;
    future.abort();
    assert!(future.await.is_err_and(|error| error.is_cancelled()));
    let result = manager.document_symbols(&file).await.unwrap();
    assert!(!result.truncated && result.symbols.is_empty());
    manager.shutdown().await;
    assert_eq!(
        server
            .methods()
            .iter()
            .filter(|name| *name == "$/cancelRequest")
            .count(),
        1
    );
}

#[tokio::test]
async fn cancelling_a_workspace_symbol_search_sends_the_original_request_id() {
    use opencode_integrations::lsp::{NavigationAction, NavigationQuery};
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().canonicalize().unwrap().join("symbols.rs");
    std::fs::write(&file, "fn go() {}").unwrap();
    let server = fake_server(|mut io| async move {
        accept_initialize_with(
            &mut io,
            json!({"textDocumentSync":2,"workspaceSymbolProvider":true}),
            0,
        )
        .await;
        assert_eq!(
            io.expect_recv("open").await["method"],
            "textDocument/didOpen"
        );
        let request = io.expect_recv("symbols").await;
        assert_eq!(request["method"], "workspace/symbol");
        assert_eq!(request["params"], json!({"query":"go"}));
        let cancel = io.expect_recv("cancellation").await;
        assert_eq!(cancel["method"], "$/cancelRequest");
        assert_eq!(cancel["params"]["id"], request["id"]);
        serve_until_shutdown(&mut io).await;
    });
    let mut config = base_config(dir.path());
    config.navigation_enabled = true;
    let manager = Arc::new(server.manager(config));
    let task = manager.clone();
    let query = NavigationQuery::new(NavigationAction::WorkspaceSymbol, None, None)
        .unwrap()
        .with_search(Some("go".into()))
        .unwrap();
    let running = tokio::spawn(async move { task.navigate(&file, query).await });
    wait_for_method(&server, "workspace/symbol").await;
    running.abort();
    assert!(running.await.is_err_and(|error| error.is_cancelled()));
    wait_for_method(&server, "$/cancelRequest").await;
    manager.shutdown().await;
    assert_eq!(
        server
            .methods()
            .iter()
            .filter(|name| *name == "$/cancelRequest")
            .count(),
        1
    );
}

#[path = "lsp/recovery.rs"]
mod recovery;
