//! T93 — end-to-end `mcp auth` / `mcp logout` tests against a deterministic
//! loopback OAuth authorization server + protected Streamable HTTP MCP server.
//!
//! Nothing leaves `127.0.0.1` and no real browser is launched: the CLI runs
//! with `--no-browser`, prints the validated authorization URL to stderr, and
//! the test acts as the browser by following `/authorize` → the CLI's loopback
//! callback. The mock server implements the pieces the real T67 flow uses:
//! RFC 9728 protected-resource metadata (via a `401` `WWW-Authenticate`
//! challenge), RFC 8414 authorization-server metadata, RFC 7591 dynamic client
//! registration, authorization-code + **PKCE S256** (the token endpoint
//! recomputes `BASE64URL(SHA256(code_verifier))` and rejects mismatches), refresh
//! token rotation, RFC 7009 revocation and a minimal MCP Streamable HTTP
//! endpoint so `mcp list` can prove the stored token connects.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::{ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStderr, ChildStdout, Command as TokioCommand};
use tokio::task::JoinHandle;

use opencode_tui::runtime::canonicalize_workspace;

#[path = "cli_oauth/mcp_login.rs"]
mod mcp_login;

const SERVER_NAME: &str = "protected";
const MCP_PATH: &str = "/mcp";

// ---------------------------------------------------------------------------
// Temp roots + child-process helpers
// ---------------------------------------------------------------------------

struct TestEnv {
    _root: TempDir,
    workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    home: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("create workspace dir");
        let workspace = canonicalize_workspace(&workspace).expect("canonicalize workspace");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_home = root.path().join("state-home");
        let home = root.path().join("home");
        for dir in [&config_home, &data_home, &state_home, &home] {
            std::fs::create_dir_all(dir).expect("create temp root subdirectory");
        }
        Self {
            _root: root,
            workspace,
            config_home,
            data_home,
            state_home,
            home,
        }
    }

    /// Global config with one OAuth-enabled Streamable HTTP server at `base`.
    fn write_oauth_config(&self, base: &str) -> String {
        let dir = self.config_home.join("opencode-rs");
        std::fs::create_dir_all(&dir).expect("create global config dir");
        let content = format!(
            "[mcp.servers.{SERVER_NAME}]\n\
             transport = \"streamable_http\"\n\
             url = \"{base}{MCP_PATH}\"\n\
             oauth = true\n"
        );
        std::fs::write(dir.join("config.toml"), content).expect("write global config.toml");
        format!("{base}{MCP_PATH}")
    }

    fn auth_store_path(&self) -> PathBuf {
        self.data_home.join("opencode-rs").join("mcp-oauth.json")
    }

    fn command(&self, args: &[&str]) -> TokioCommand {
        let mut command = TokioCommand::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(args)
            .current_dir(&self.workspace)
            .env("XDG_CONFIG_HOME", &self.config_home)
            .env("XDG_DATA_HOME", &self.data_home)
            .env("XDG_STATE_HOME", &self.state_home)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("APPDATA", &self.config_home)
            .env("LOCALAPPDATA", &self.data_home)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("META_API_KEY")
            .env_remove("OPENCODE_RS_MODELS")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn run_cli(&self, args: &[&str]) -> Output {
        let mut command = self.command(args);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("spawn opencode-rs `{}`: {error}", args.join(" ")));
        match tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await {
            Ok(result) => result.unwrap_or_else(|error| {
                panic!("wait for opencode-rs `{}`: {error}", args.join(" "))
            }),
            Err(_) => panic!("opencode-rs `{}` did not finish within 30s", args.join(" ")),
        }
    }
}

/// A running `mcp auth --no-browser` child whose stderr is read incrementally
/// until the authorization URL is printed.
struct RunningAuth {
    child: Child,
    stdout: Option<ChildStdout>,
    stderr: BufReader<ChildStderr>,
    captured_stderr: String,
}

impl RunningAuth {
    async fn spawn(env: &TestEnv, args: &[&str]) -> Self {
        let mut command = env.command(args);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .unwrap_or_else(|error| panic!("spawn opencode-rs `{}`: {error}", args.join(" ")));
        let stdout = child.stdout.take();
        let stderr = BufReader::new(child.stderr.take().expect("child stderr pipe"));
        Self {
            child,
            stdout,
            stderr,
            captured_stderr: String::new(),
        }
    }

    /// Read stderr lines until the authorization URL is printed.
    async fn read_auth_url(&mut self, timeout: Duration) -> String {
        loop {
            let mut line = String::new();
            let read = tokio::time::timeout(timeout, self.stderr.read_line(&mut line))
                .await
                .expect("timed out waiting for the authorization URL on stderr")
                .expect("read child stderr");
            assert!(
                read > 0,
                "child stderr closed before printing the authorization URL"
            );
            let line = line.trim_end_matches(['\r', '\n']).to_owned();
            self.captured_stderr.push_str(&line);
            self.captured_stderr.push('\n');
            if line.starts_with("http://127.0.0.1:") && line.contains("/authorize?") {
                return line;
            }
        }
    }

    /// Read the rest of stderr, wait for exit (bounded) and collect stdout.
    async fn finish(mut self, timeout: Duration) -> (ExitStatus, String, String) {
        let mut stderr = self.stderr;
        let reader = tokio::spawn(async move {
            let mut rest = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                match stderr.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => rest.push_str(&line),
                }
            }
            rest
        });
        let status = match tokio::time::timeout(timeout, self.child.wait()).await {
            Ok(result) => result.expect("wait for the child"),
            Err(_) => {
                let _ = self.child.kill().await;
                panic!("mcp auth child did not exit within {timeout:?}");
            }
        };
        self.captured_stderr
            .push_str(&reader.await.expect("stderr reader task"));
        let mut stdout = String::new();
        if let Some(mut out) = self.stdout.take() {
            let _ =
                tokio::time::timeout(Duration::from_secs(5), out.read_to_string(&mut stdout)).await;
        }
        (status, stdout, self.captured_stderr)
    }
}

fn assert_no_tokens(output: &str, tokens: &[&str], context: &str) {
    for token in tokens {
        assert!(
            !output.contains(token),
            "{context}: secret `{token}` leaked into output: {output}"
        );
    }
}

#[path = "support/private_store.rs"]
mod private_store;
use private_store::assert_regular_store;

fn read_token_store(env: &TestEnv) -> Value {
    let bytes = std::fs::read(env.auth_store_path()).expect("read mcp-oauth.json");
    serde_json::from_slice(&bytes).expect("mcp-oauth.json must be valid JSON")
}

// ---------------------------------------------------------------------------
// Tiny synchronous HTTP client for the test's simulated browser (loopback only)
// ---------------------------------------------------------------------------

fn http_request(
    method: &str,
    url: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> (u16, Vec<(String, String)>, String) {
    use std::io::{Read as _, Write as _};
    let rest = url
        .strip_prefix("http://")
        .unwrap_or_else(|| panic!("not a plain http URL: {url}"));
    let (authority, target) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let (host, port) = authority
        .rsplit_once(':')
        .unwrap_or_else(|| panic!("URL has no explicit port: {url}"));
    let port: u16 = port.parse().expect("URL port");
    let mut stream = std::net::TcpStream::connect((host, port)).expect("connect loopback URL");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set read timeout");
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .expect("set write timeout");
    let mut request = format!(
        "{method} {target} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nAccept: */*\r\n"
    );
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }
    stream
        .write_all(request.as_bytes())
        .expect("write HTTP request");
    let _ = stream.flush();
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .expect("read HTTP response");
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("bad HTTP status line in response: {head}"));
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect();
    (status, headers, body.to_owned())
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Act as the browser: GET `/authorize` (no redirect following), then GET the
/// loopback callback URL it redirects to. Returns the callback status/body and
/// the authorization request's query map.
fn simulate_browser(authorize_url: &str) -> (BTreeMap<String, String>, u16, String) {
    let (status, headers, _) = http_request("GET", authorize_url, &[], None);
    assert_eq!(
        status, 302,
        "the mock /authorize endpoint must redirect to the loopback callback"
    );
    let location = header_value(&headers, "location")
        .unwrap_or_else(|| panic!("302 response has no Location header: {headers:?}"))
        .to_owned();
    assert!(
        location.starts_with("http://127.0.0.1:"),
        "the callback must be on the CLI loopback listener: {location}"
    );
    let (callback_status, _headers, callback_body) = http_request("GET", &location, &[], None);
    (parse_query(authorize_url), callback_status, callback_body)
}

fn parse_query(url: &str) -> BTreeMap<String, String> {
    let query = url.split_once('?').map(|(_, query)| query).unwrap_or("");
    let mut pairs = BTreeMap::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        pairs.insert(percent_decode(key), percent_decode(value));
    }
    pairs
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        if bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// Loopback mock: OAuth authorization server + protected MCP endpoint
// ---------------------------------------------------------------------------

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let combined = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((combined >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((combined >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((combined >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(combined & 63) as usize] as char);
        }
    }
    out
}

/// SHA-256 (FIPS 180-4) in a few lines so the mock's PKCE S256 check needs no
/// extra test dependency (the TUI crate only pins `tempfile` for tests).
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (index, word) in w.iter_mut().take(16).enumerate() {
            let start = index * 4;
            *word = u32::from_be_bytes([
                chunk[start],
                chunk[start + 1],
                chunk[start + 2],
                chunk[start + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (index, value) in [a, b, c, d, e, f, g, hh].iter().enumerate() {
            h[index] = h[index].wrapping_add(*value);
        }
    }
    let mut out = [0u8; 32];
    for (index, word) in h.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn pkce_s256(verifier: &str) -> String {
    base64url(&sha256(verifier.as_bytes()))
}

#[test]
fn test_sha256_matches_the_fips_180_4_vector() {
    let digest = sha256(b"abc");
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(
        hex,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[derive(Debug, Clone)]
struct CodeRecord {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    resource: Option<String>,
}

#[derive(Debug, Clone)]
struct McpRequestRecord {
    method: String,
    authorization: Option<String>,
}

struct MockState {
    base: String,
    requests: usize,
    sent_label: bool,
    next: u64,
    clients: HashMap<String, Vec<String>>,
    codes: HashMap<String, CodeRecord>,
    access_tokens: HashSet<String>,
    refresh_tokens: HashMap<String, String>,
    expires_in: u64,
    pkce_verified: bool,
    registration_requests: Vec<Value>,
    authorize_queries: Vec<BTreeMap<String, String>>,
    token_forms: Vec<BTreeMap<String, String>>,
    revoke_forms: Vec<BTreeMap<String, String>>,
    revoke_status: u16,
    revocation_gate: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
    mcp_requests: Vec<McpRequestRecord>,
}

impl MockState {
    fn new(base: &str) -> Self {
        Self {
            base: base.to_owned(),
            requests: 0,
            sent_label: false,
            next: 1,
            clients: HashMap::new(),
            codes: HashMap::new(),
            access_tokens: HashSet::new(),
            refresh_tokens: HashMap::new(),
            expires_in: 3600,
            pkce_verified: false,
            registration_requests: Vec::new(),
            authorize_queries: Vec::new(),
            token_forms: Vec::new(),
            revoke_forms: Vec::new(),
            revoke_status: 200,
            revocation_gate: None,
            mcp_requests: Vec::new(),
        }
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        id
    }

    fn issue_tokens(&mut self, client_id: &str) -> Value {
        let id = self.next_id();
        let access = format!("cli-access-token-{id}");
        let refresh = format!("cli-refresh-token-{id}");
        self.access_tokens.insert(access.clone());
        self.refresh_tokens
            .insert(refresh.clone(), client_id.to_owned());
        json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": self.expires_in,
            "refresh_token": refresh,
        })
    }
}

struct MockServer {
    base: String,
    state: Arc<Mutex<MockState>>,
    handle: JoinHandle<()>,
}

impl MockServer {
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock OAuth server");
        let port = listener.local_addr().expect("mock addr").port();
        let base = format!("http://127.0.0.1:{port}");
        let state = Arc::new(Mutex::new(MockState::new(&base)));
        let accept_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _peer)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&accept_state);
                tokio::spawn(async move {
                    handle_mock_connection(stream, state).await;
                });
            }
        });
        Self {
            base,
            state,
            handle,
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut MockState) -> R) -> R {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct MockRequest {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

async fn read_request(stream: &mut TcpStream) -> Option<MockRequest> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(index) = find_subslice(&buffer, b"\r\n\r\n") {
            break index;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > 4 * 1024 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
        if body.len() > 4 * 1024 * 1024 {
            return None;
        }
    }
    body.truncate(content_length);
    Some(MockRequest {
        method,
        target,
        headers,
        body,
    })
}

struct MockReply {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl MockReply {
    fn json(status: u16, reason: &'static str, value: Value) -> Self {
        Self {
            status,
            reason,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: value.to_string().into_bytes(),
        }
    }

    fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_owned(), value.into()));
        self
    }

    fn redirect(location: String) -> Self {
        Self {
            status: 302,
            reason: "Found",
            headers: vec![("Location".to_owned(), location)],
            body: Vec::new(),
        }
    }

    fn empty(status: u16, reason: &'static str) -> Self {
        Self {
            status,
            reason,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

async fn write_reply(stream: &mut TcpStream, reply: MockReply) {
    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.reason,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes()).await;
    let _ = stream.write_all(&reply.body).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
}

fn parse_form(body: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(body);
    let mut pairs = BTreeMap::new();
    for pair in text.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        pairs.insert(percent_decode(key), percent_decode(value));
    }
    pairs
}

fn oauth_error(status: u16, reason: &'static str, error: &str, description: &str) -> MockReply {
    MockReply::json(
        status,
        reason,
        json!({"error": error, "error_description": description}),
    )
}

fn mcp_result(id: Value, result: Value) -> MockReply {
    MockReply::json(
        200,
        "OK",
        json!({"jsonrpc": "2.0", "id": id, "result": result}),
    )
}

fn route(state: &Arc<Mutex<MockState>>, request: &MockRequest) -> MockReply {
    let (path, query) = match request.target.split_once('?') {
        Some((path, query)) => (path, parse_query(&format!("/?{query}"))),
        None => (request.target.as_str(), BTreeMap::new()),
    };
    let method = request.method.as_str();
    let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
    guard.requests += 1;
    guard.sent_label |= request.target.contains(LOCAL_LABEL)
        || request
            .headers
            .values()
            .any(|value| value.contains(LOCAL_LABEL))
        || find_subslice(&request.body, LOCAL_LABEL.as_bytes()).is_some();

    // --- discovery ---------------------------------------------------------
    if method == "GET" && path == "/.well-known/oauth-protected-resource" {
        return MockReply::json(
            200,
            "OK",
            json!({
                "resource": format!("{}{MCP_PATH}", guard.base),
                "authorization_servers": [guard.base],
                "scopes_supported": ["mcp:tools"],
                "bearer_methods_supported": ["header"],
            }),
        );
    }
    if method == "GET" && path == "/.well-known/oauth-authorization-server" {
        return MockReply::json(
            200,
            "OK",
            json!({
                "issuer": guard.base,
                "authorization_endpoint": format!("{}/authorize", guard.base),
                "token_endpoint": format!("{}/token", guard.base),
                "registration_endpoint": format!("{}/register", guard.base),
                "revocation_endpoint": format!("{}/revoke", guard.base),
                "response_types_supported": ["code"],
                "grant_types_supported": ["authorization_code", "refresh_token"],
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none"],
                "scopes_supported": ["mcp:tools"],
            }),
        );
    }

    // --- dynamic client registration (RFC 7591) -----------------------------
    if method == "POST" && path == "/register" {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        guard.registration_requests.push(body.clone());
        let redirect_uris: Vec<String> = body
            .get("redirect_uris")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let Some(redirect_uri) = redirect_uris.first() else {
            return oauth_error(
                400,
                "Bad Request",
                "invalid_client_metadata",
                "no redirect_uris",
            );
        };
        if !redirect_uri.starts_with("http://127.0.0.1:") || !redirect_uri.ends_with("/callback") {
            return oauth_error(
                400,
                "Bad Request",
                "invalid_redirect_uri",
                "expected an ephemeral loopback /callback redirect URI",
            );
        }
        let client_id = format!("cli-client-{}", guard.next_id());
        guard
            .clients
            .insert(client_id.clone(), redirect_uris.clone());
        return MockReply::json(
            201,
            "Created",
            json!({
                "client_id": client_id,
                "redirect_uris": redirect_uris,
                "token_endpoint_auth_method": "none",
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
            }),
        );
    }

    // --- authorization endpoint --------------------------------------------
    if method == "GET" && path == "/authorize" {
        guard.authorize_queries.push(query.clone());
        if query.get("response_type").map(String::as_str) != Some("code") {
            return oauth_error(
                400,
                "Bad Request",
                "unsupported_response_type",
                "expected code",
            );
        }
        let client_id = query.get("client_id").cloned().unwrap_or_default();
        let redirect_uri = query.get("redirect_uri").cloned().unwrap_or_default();
        let Some(registered) = guard.clients.get(&client_id) else {
            return oauth_error(400, "Bad Request", "invalid_client", "unknown client_id");
        };
        if !registered.iter().any(|uri| uri == &redirect_uri) {
            return oauth_error(
                400,
                "Bad Request",
                "invalid_redirect_uri",
                "redirect_uri was not registered for this client",
            );
        }
        let state_param = query
            .get("state")
            .filter(|value| !value.is_empty())
            .cloned()
            .unwrap_or_default();
        let challenge = query.get("code_challenge").cloned().unwrap_or_default();
        if state_param.is_empty()
            || challenge.is_empty()
            || query.get("code_challenge_method").map(String::as_str) != Some("S256")
        {
            return oauth_error(
                400,
                "Bad Request",
                "invalid_request",
                "state and a PKCE S256 code_challenge are required",
            );
        }
        let id = guard.next_id();
        let code = format!("auth-code-cli-secret-{id}");
        guard.codes.insert(
            code.clone(),
            CodeRecord {
                client_id,
                redirect_uri: redirect_uri.clone(),
                challenge,
                resource: query.get("resource").cloned(),
            },
        );
        let separator = if redirect_uri.contains('?') { '&' } else { '?' };
        let location = format!("{redirect_uri}{separator}code={code}&state={state_param}");
        return MockReply::redirect(location);
    }

    // --- token endpoint: code exchange + refresh rotation -------------------
    if method == "POST" && path == "/token" {
        let form = parse_form(&request.body);
        guard.token_forms.push(form.clone());
        match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") => {
                let Some(code) = form.get("code").cloned() else {
                    return oauth_error(400, "Bad Request", "invalid_request", "missing code");
                };
                let Some(record) = guard.codes.remove(&code) else {
                    return oauth_error(
                        400,
                        "Bad Request",
                        "invalid_grant",
                        "unknown or used code",
                    );
                };
                if form.get("client_id") != Some(&record.client_id) {
                    return oauth_error(400, "Bad Request", "invalid_client", "client_id mismatch");
                }
                if form.get("redirect_uri") != Some(&record.redirect_uri) {
                    return oauth_error(
                        400,
                        "Bad Request",
                        "invalid_grant",
                        "redirect_uri mismatch",
                    );
                }
                let Some(verifier) = form.get("code_verifier").cloned() else {
                    return oauth_error(
                        400,
                        "Bad Request",
                        "invalid_grant",
                        "missing code_verifier",
                    );
                };
                if pkce_s256(&verifier) != record.challenge {
                    return oauth_error(
                        400,
                        "Bad Request",
                        "invalid_grant",
                        "PKCE S256 verification failed",
                    );
                }
                guard.pkce_verified = true;
                if let Some(resource) = &record.resource {
                    if resource != &format!("{}{MCP_PATH}", guard.base) {
                        return oauth_error(
                            400,
                            "Bad Request",
                            "invalid_target",
                            "unexpected resource",
                        );
                    }
                }
                let token_response = guard.issue_tokens(&record.client_id);
                return MockReply::json(200, "OK", token_response);
            }
            Some("refresh_token") => {
                let Some(refresh) = form.get("refresh_token").cloned() else {
                    return oauth_error(
                        400,
                        "Bad Request",
                        "invalid_request",
                        "missing refresh_token",
                    );
                };
                let Some(client_id) = guard.refresh_tokens.remove(&refresh) else {
                    return oauth_error(
                        400,
                        "Bad Request",
                        "invalid_grant",
                        "unknown or rotated refresh token",
                    );
                };
                if form.get("client_id") != Some(&client_id) {
                    return oauth_error(400, "Bad Request", "invalid_client", "client_id mismatch");
                }
                let token_response = guard.issue_tokens(&client_id);
                return MockReply::json(200, "OK", token_response);
            }
            _ => {
                return oauth_error(
                    400,
                    "Bad Request",
                    "unsupported_grant_type",
                    "unsupported grant",
                );
            }
        }
    }

    // --- revocation endpoint (RFC 7009) -------------------------------------
    if method == "POST" && path == "/revoke" {
        let form = parse_form(&request.body);
        guard.revoke_forms.push(form.clone());
        if guard.revoke_status != 200 {
            return oauth_error(
                guard.revoke_status,
                "Revocation Failed",
                "server_error",
                "the revocation endpoint is configured to fail",
            );
        }
        if let Some(token) = form.get("token") {
            guard.access_tokens.remove(token);
            guard.refresh_tokens.remove(token);
        }
        return MockReply::json(200, "OK", json!({}));
    }

    // --- protected MCP endpoint (Streamable HTTP) ---------------------------
    if path == MCP_PATH {
        let authorization = request.headers.get("authorization").cloned();
        let bearer = authorization
            .as_deref()
            .and_then(|value| value.strip_prefix("Bearer "));
        let authorized = bearer.is_some_and(|token| guard.access_tokens.contains(token));
        if !authorized {
            return MockReply::json(
                401,
                "Unauthorized",
                json!({"error": "invalid_token"}),
            )
            .with_header(
                "WWW-Authenticate",
                format!(
                    "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\", error=\"invalid_token\"",
                    guard.base
                ),
            );
        }
        if method == "DELETE" {
            return MockReply::empty(200, "OK");
        }
        if method == "GET" {
            // The client probes a standalone notification SSE stream; we do not
            // offer one (notifications are not needed for these tests).
            return MockReply::empty(405, "Method Not Allowed");
        }
        if method != "POST" {
            return MockReply::empty(405, "Method Not Allowed");
        }
        let message: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let rpc_method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        guard.mcp_requests.push(McpRequestRecord {
            method: rpc_method.clone(),
            authorization,
        });
        let Some(id) = message.get("id").cloned() else {
            // Notification (`notifications/initialized`, …): 202 with no body.
            return MockReply::empty(202, "Accepted");
        };
        let result = match rpc_method.as_str() {
            "initialize" => {
                return mcp_result(
                    id,
                    json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}, "prompts": {}, "resources": {}},
                        "serverInfo": {"name": "cli-oauth-mock", "version": "0.1.0"},
                    }),
                )
                .with_header("Mcp-Session-Id", "mock-session-1");
            }
            "tools/list" => json!({
                "tools": [{
                    "name": "ping",
                    "description": "Ping the mock MCP server.",
                    "inputSchema": {"type": "object", "properties": {}},
                }],
            }),
            "prompts/list" => json!({"prompts": []}),
            "resources/list" => json!({"resources": []}),
            "resources/templates/list" => json!({"resourceTemplates": []}),
            "tools/call" => json!({"content": [{"type": "text", "text": "pong"}]}),
            other => {
                return MockReply::json(
                    200,
                    "OK",
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32601, "message": format!("unknown method: {other}")},
                    }),
                );
            }
        };
        return mcp_result(id, result);
    }

    oauth_error(404, "Not Found", "not_found", "unknown route")
}

async fn handle_mock_connection(mut stream: TcpStream, state: Arc<Mutex<MockState>>) {
    let Some(request) = read_request(&mut stream).await else {
        return;
    };
    let reply = route(&state, &request);
    if request.target == "/revoke" && request.method == "POST" {
        let gate = state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .revocation_gate
            .take();
        if let Some((arrived, resume)) = gate {
            let _ = arrived.send(());
            let _ = resume.await;
        }
    }
    write_reply(&mut stream, reply).await;
}

// ---------------------------------------------------------------------------
// Shared test helpers
// ---------------------------------------------------------------------------

/// Run `mcp auth <SERVER_NAME> --no-browser --timeout <timeout>`, follow the
/// printed authorization URL as a browser, and return `(status, stdout, stderr)`.
async fn login_with_browser(env: &TestEnv, timeout_secs: u64) -> (ExitStatus, String, String) {
    let mut running = RunningAuth::spawn(
        env,
        &[
            "mcp",
            "auth",
            SERVER_NAME,
            "--no-browser",
            "--timeout",
            &timeout_secs.to_string(),
        ],
    )
    .await;
    let url = running.read_auth_url(Duration::from_secs(20)).await;
    let (query, callback_status, callback_body) =
        tokio::task::spawn_blocking(move || simulate_browser(&url))
            .await
            .expect("simulated browser task");
    assert_eq!(
        callback_status, 200,
        "the CLI loopback callback answers 200"
    );
    assert!(
        callback_body.contains("Signed in"),
        "the callback page confirms sign-in: {callback_body}"
    );
    assert_eq!(query.get("response_type").map(String::as_str), Some("code"));
    assert_eq!(
        query.get("code_challenge_method").map(String::as_str),
        Some("S256"),
        "the authorization URL requests PKCE S256"
    );
    running.finish(Duration::from_secs(20)).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_exact_auth_rejects_padded_names_before_discovery_or_callback() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);
    let path = env.config_home.join("opencode-rs/config.toml");
    let registered = std::fs::read_to_string(&path).unwrap();
    let padded = registered.replace("[mcp.servers.protected]", "[mcp.servers.' protected']");
    std::fs::write(&path, format!("{registered}\n{padded}")).unwrap();
    for name in [" protected", "protected ", "protected\u{3000}"] {
        let out = env
            .run_cli(&["mcp", "auth", name, "--no-browser", "--timeout", "1"])
            .await;
        mock.with(|state| assert_eq!(state.requests, 0));
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("exact MCP server name"));
        assert!(!error.contains("protected") && !error.contains(&mock.base));
        assert!(!env.auth_store_path().exists());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_inventory_follows_the_explicit_profile_even_when_the_project_is_the_same() {
    use opencode_integrations::config::ConfigPaths;
    use opencode_tui::cli::inventory::mcp_list;
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);
    let (status, _, _) = login_with_browser(&env, 20).await;
    assert!(status.success());
    let account = ConfigPaths::from_roots(&env.config_home, &env.data_home, &env.workspace);
    let fresh = ConfigPaths::from_roots(
        &env.config_home,
        env.data_home.join("fresh"),
        &env.workspace,
    );
    let settings = std::fs::read(&account.global_config).unwrap();
    for (paths, connected, auth) in [
        (&account, true, "authorized"),
        (&fresh, false, "needs_auth"),
        (&account, true, "authorized"),
    ] {
        let list = mcp_list(paths).await.unwrap();
        assert_eq!(list.servers.len(), 1);
        assert_eq!(list.servers[0].name, SERVER_NAME);
        assert_eq!(list.servers[0].connected, connected);
        assert_eq!(list.servers[0].auth.state, auth);
    }
    let seen = mock.with(|state| state.mcp_requests.len());
    let relative = ConfigPaths::from_roots(&env.config_home, "relative-root", &env.workspace);
    assert!(mcp_list(&relative).await.is_err());
    mock.with(|state| assert_eq!(state.mcp_requests.len(), seen));
    assert_eq!(std::fs::read(&account.global_config).unwrap(), settings);
    assert!(!fresh.data_dir.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_progress_precedes_a_held_handshake_and_rechecks_before_the_final_list() {
    for changed in [false, true] {
        let env = TestEnv::new();
        let dir = env.config_home.join("opencode-rs");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let source = format!(
            "[mcp.servers.off]\nenabled=false\ntransport='stdio'\ncommand='private-command'\n\
             [mcp.servers.slow]\ntransport='streamable_http'\nurl='http://{}/private-path'\noauth=false\n",
            listener.local_addr().unwrap()
        );
        std::fs::write(&file, &source).unwrap();
        let mut child = env
            .command(&["mcp", "list", "--progress"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut events = BufReader::new(child.stderr.take().unwrap());
        let mut preview = String::new();
        let mut stream = tokio::time::timeout(Duration::from_secs(15), async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_request(&mut stream).await.unwrap();
            assert_eq!(request.target, "/private-path");
            for _ in 0..3 {
                assert!(events.read_line(&mut preview).await.unwrap() > 0);
            }
            stream
        })
        .await
        .expect("progress must arrive before the server answers");
        assert_eq!(
            preview,
            "Checking MCP servers (1 pending)\n○ off   disabled\n… slow  pending\n"
        );
        assert!(child.try_wait().unwrap().is_none());
        if changed {
            std::fs::write(&file, source.replace("private-command", "revised-command")).unwrap();
        }
        write_reply(&mut stream, MockReply::empty(401, "Unauthorized")).await;
        drop(listener);
        let output = tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        let mut final_stderr = String::new();
        events.read_to_string(&mut final_stderr).await.unwrap();
        if changed {
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(
                final_stderr.contains("Could not verify the same global MCP settings"),
                "{final_stderr}"
            );
            assert!(!final_stderr.contains("private-") && !final_stderr.contains("revised-"));
        } else {
            assert!(
                output.status.success() && final_stderr.is_empty(),
                "{final_stderr}"
            );
            assert_eq!(
                output.stdout,
                "○ off   disabled\n✗ slow  failed\n".as_bytes()
            );
        }
        assert!(!env.auth_store_path().exists());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_short_list_distinguishes_oauth_challenge_from_plain_http_failure() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    let endpoint = env.write_oauth_config(&mock.base);
    let config = env.config_home.join("opencode-rs/config.toml");
    let original = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!(
        "{original}\n[mcp.servers.plain]\ntransport='streamable_http'\nurl='{endpoint}'\noauth=false\n"
    )).unwrap();
    let short = env.run_cli(&["mcp", "list", "--short"]).await;
    assert!(short.status.success() && short.stderr.is_empty());
    assert_eq!(
        short.stdout,
        "✗ plain      failed\n⚠ protected  needs authentication\n".as_bytes()
    );
    let raw = env.run_cli(&["mcp", "list", "--json"]).await;
    assert!(raw.status.success());
    let report: Value = serde_json::from_slice(&raw.stdout).unwrap();
    let rows = &report["servers"];
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["auth"]["state"], "none");
    assert_eq!(rows[1]["status"], "failed");
    assert_eq!(rows[1]["auth"]["state"], "needs_auth");
    assert!(!env.auth_store_path().exists());
    mock.with(|state| {
        assert!(state.registration_requests.is_empty());
        assert!(state.authorize_queries.is_empty());
        assert!(state.token_forms.is_empty());
    });
}

// ---------------------------------------------------------------------------
// 1. Full `mcp auth --no-browser` flow + `mcp list` + `mcp logout` revocation
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_no_browser_runs_pkce_dcr_stores_0600_connects_and_logout_revokes() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    let mcp_url = env.write_oauth_config(&mock.base);
    let auth_url_prefix = format!("{}/authorize?", mock.base);

    let (status, stdout, stderr) = login_with_browser(&env, 20).await;
    assert_eq!(
        status.code(),
        Some(0),
        "mcp auth must exit 0\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("Signed in to MCP server `protected`"),
        "stdout reports the sign-in: {stdout}"
    );
    assert!(
        stdout.contains(&env.auth_store_path().display().to_string()),
        "stdout names the token store: {stdout}"
    );
    assert!(
        stderr.contains("Starting OAuth sign-in for MCP server `protected`"),
        "stderr shows concise progress: {stderr}"
    );
    assert!(
        stderr.contains("Open this URL in your browser"),
        "--no-browser explains what to do with the printed URL: {stderr}"
    );
    assert!(
        stderr.contains(&auth_url_prefix),
        "stderr prints the authorization URL: {stderr}"
    );
    assert!(!stdout.contains("panicked") && !stderr.contains("panicked"));
    // No access/refresh token, authorization code or verifier is ever printed.
    assert_no_tokens(
        &format!("{stdout}\n{stderr}"),
        &[
            "cli-access-token-3",
            "cli-refresh-token-3",
            "auth-code-cli-secret-2",
        ],
        "mcp auth output",
    );
    assert!(
        !stderr.contains("code_verifier"),
        "the PKCE verifier never leaves the process: {stderr}"
    );

    // --- Authorization-server side: DCR, PKCE and the token exchange --------
    let (registrations, authorize_queries, token_forms, pkce_verified) = mock.with(|state| {
        (
            state.registration_requests.clone(),
            state.authorize_queries.clone(),
            state.token_forms.clone(),
            state.pkce_verified,
        )
    });
    assert_eq!(
        registrations.len(),
        1,
        "dynamic client registration ran once"
    );
    let registration = &registrations[0];
    assert_eq!(registration["client_name"], json!("TruongCode"));
    assert_eq!(
        registration["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(registration["response_types"], json!(["code"]));
    assert_eq!(registration["token_endpoint_auth_method"], json!("none"));
    let registered_redirect = registration["redirect_uris"][0]
        .as_str()
        .expect("registered redirect URI");
    assert!(
        registered_redirect.starts_with("http://127.0.0.1:")
            && registered_redirect.ends_with("/callback"),
        "DCR registers the loopback callback: {registered_redirect}"
    );

    assert_eq!(
        authorize_queries.len(),
        1,
        "the authorization URL was opened once"
    );
    let authorize = &authorize_queries[0];
    assert_eq!(
        authorize.get("response_type").map(String::as_str),
        Some("code")
    );
    assert_eq!(
        authorize.get("client_id").map(String::as_str),
        Some("cli-client-1")
    );
    assert_eq!(
        authorize.get("redirect_uri").map(String::as_str),
        Some(registered_redirect)
    );
    let challenge = authorize
        .get("code_challenge")
        .expect("PKCE code_challenge")
        .clone();
    assert_eq!(
        authorize.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(
        challenge.chars().count(),
        43,
        "base64url(SHA256(verifier)) is 43 characters: {challenge}"
    );
    assert!(!authorize
        .get("state")
        .map(String::as_str)
        .unwrap_or("")
        .is_empty());
    assert_eq!(
        authorize.get("resource").map(String::as_str),
        Some(mcp_url.as_str()),
        "the RFC 8707 resource indicator is the MCP server URL"
    );

    assert_eq!(token_forms.len(), 1, "one authorization-code exchange");
    let exchange = &token_forms[0];
    assert_eq!(
        exchange.get("grant_type").map(String::as_str),
        Some("authorization_code")
    );
    assert_eq!(
        exchange.get("client_id").map(String::as_str),
        Some("cli-client-1")
    );
    assert_eq!(
        exchange.get("redirect_uri").map(String::as_str),
        Some(registered_redirect)
    );
    let verifier = exchange.get("code_verifier").expect("PKCE code_verifier");
    assert_eq!(verifier.chars().count(), 43, "PKCE verifier length");
    assert_ne!(
        verifier, &challenge,
        "verifier and challenge are different values"
    );
    assert!(
        pkce_verified,
        "the token endpoint recomputed BASE64URL(SHA256(code_verifier)) and accepted it"
    );
    assert!(exchange.contains_key("code"));
    assert!(exchange.contains_key("resource"));

    // --- Token store: 0600, bound to the server URL, discovery + refresh ----
    let store_path = env.auth_store_path();
    assert!(store_path.is_file(), "mcp auth writes the token store");
    assert_regular_store(&store_path);
    let stored = read_token_store(&env);
    let entry = &stored["servers"]["protected"];
    assert_eq!(entry["server_url"], json!(mcp_url));
    assert_eq!(entry["tokens"]["access_token"], json!("cli-access-token-3"));
    assert_eq!(
        entry["tokens"]["refresh_token"],
        json!("cli-refresh-token-3")
    );
    assert_eq!(entry["tokens"]["token_type"], json!("Bearer"));
    assert!(
        entry["tokens"]["expires_at"].as_i64().is_some(),
        "absolute expiry is stored"
    );
    assert_eq!(entry["client"]["client_id"], json!("cli-client-1"));
    assert_eq!(
        entry["discovery"]["authorization_endpoint"],
        json!(format!("{}/authorize", mock.base))
    );
    assert_eq!(
        entry["discovery"]["token_endpoint"],
        json!(format!("{}/token", mock.base))
    );
    assert_eq!(
        entry["discovery"]["revocation_endpoint"],
        json!(format!("{}/revoke", mock.base))
    );
    assert_eq!(
        entry["discovery"]["registration_endpoint"],
        json!(format!("{}/register", mock.base))
    );

    // --- `mcp list` connects with the stored bearer token -------------------
    let listed = env.run_cli(&["mcp", "list", "--json"]).await;
    assert_eq!(listed.status.code(), Some(0), "mcp list with stored token");
    let list_text = String::from_utf8_lossy(&listed.stdout).into_owned();
    let payload: Value = serde_json::from_str(list_text.trim()).expect("mcp list JSON");
    let server = &payload["servers"][0];
    assert_eq!(server["name"], json!("protected"));
    assert_eq!(
        server["connected"],
        json!(true),
        "stored token connects: {payload}"
    );
    assert_eq!(server["status"], json!("connected"));
    assert_eq!(
        server["auth"]["state"],
        json!("authorized"),
        "payload: {payload}"
    );
    assert_eq!(server["tools"], json!(1));
    assert_no_tokens(
        &format!("{list_text}\n{}", String::from_utf8_lossy(&listed.stderr)),
        &[
            "cli-access-token-3",
            "cli-refresh-token-3",
            "cli-access-token-4",
        ],
        "mcp list output",
    );
    mock.with(|state| {
        assert!(
            state.mcp_requests.iter().any(|request| {
                request.method == "initialize"
                    && request.authorization.as_deref() == Some("Bearer cli-access-token-3")
            }),
            "the MCP initialize request carried the stored bearer token: {:?}",
            state.mcp_requests
        );
        assert!(state
            .mcp_requests
            .iter()
            .any(|request| request.method == "tools/list"));
    });

    // --- `mcp logout`: RFC 7009 revocation then local deletion --------------
    let logout = env.run_cli(&["mcp", "logout", "protected"]).await;
    let logout_stdout = String::from_utf8_lossy(&logout.stdout).into_owned();
    let logout_stderr = String::from_utf8_lossy(&logout.stderr).into_owned();
    assert_eq!(
        logout.status.code(),
        Some(0),
        "mcp logout exit 0\nstdout:\n{logout_stdout}\nstderr:\n{logout_stderr}"
    );
    assert!(
        logout_stdout.contains(
            "Signed out of MCP server `protected`: token revoked and local tokens deleted."
        ),
        "stdout reports revocation + deletion: {logout_stdout}"
    );
    assert_no_tokens(
        &format!("{logout_stdout}\n{logout_stderr}"),
        &[
            "cli-access-token-3",
            "cli-refresh-token-3",
            "cli-access-token-4",
            "cli-refresh-token-4",
        ],
        "mcp logout output",
    );
    mock.with(|state| {
        assert_eq!(
            state.revoke_forms.len(),
            1,
            "one revocation request was sent"
        );
        let form = &state.revoke_forms[0];
        assert_eq!(
            form.get("token").map(String::as_str),
            Some("cli-refresh-token-3"),
            "the refresh token is revoked first when present"
        );
        assert_eq!(
            form.get("token_type_hint").map(String::as_str),
            Some("refresh_token")
        );
        assert_eq!(
            form.get("client_id").map(String::as_str),
            Some("cli-client-1")
        );
    });
    assert!(
        !store_path.exists(),
        "removing the last server deletes the token file"
    );
}

// ---------------------------------------------------------------------------
// 2. `mcp logout` still signs out locally when revocation fails
// ---------------------------------------------------------------------------

const LOCAL_LABEL: &str = "SunriseFixture";

#[tokio::test]
async fn mcp_label_refuses_stale_private_or_ambiguous_text_and_never_echoes_inputs() {
    use opencode_integrations::config::AuthStore;
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};

    let env = TestEnv::new();
    let endpoint = env.write_oauth_config("http://127.0.0.1:9");
    let config = env.config_home.join("opencode-rs/config.toml");
    let base = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config,format!("{base}\n[mcp.servers.other]\ntransport='streamable_http'\nurl='http://127.0.0.1:9/other'\nheaders={{Authorization='bearer HeaderOnly'}}\n")).unwrap();
    let store = OAuthTokenStore::new(env.auth_store_path());
    let mut auth = StoredServerAuth {
        server_url: endpoint,
        resource: None,
        tokens: StoredTokens {
            access_token: "PrivateAccess".into(),
            ..Default::default()
        },
        client: None,
        discovery: None,
        updated_at: 1,
    };
    store.write_server(SERVER_NAME, &auth).unwrap();
    let keys = AuthStore::new(env.data_home.join("opencode-rs/auth.toml"));
    keys.save_api_key("anthropic", "PrivateProvider").unwrap();
    let show = ["mcp", "label", SERVER_NAME];
    let set = ["mcp", "label", SERVER_NAME, "--set", LOCAL_LABEL];
    assert!(env.run_cli(&set).await.status.success());
    let before = std::fs::read(store.path()).unwrap();
    for bad in [
        "PrivateAccess",
        "My PrivateProvider",
        "HeaderOnly",
        "AuthEnv",
        "Unexpected\nBreak",
        "sk-example",
        "--clear",
        "Private\u{202e}Value",
    ] {
        let out = env
            .command(&["mcp", "label", SERVER_NAME, "--set", bad])
            .env("ANTHROPIC_API_KEY", "AuthEnv")
            .output()
            .await
            .unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert_no_tokens(
            &String::from_utf8_lossy(&out.stderr),
            &[bad, LOCAL_LABEL],
            "label refusal",
        );
    }
    let conflict = env
        .run_cli(&[
            "mcp",
            "label",
            SERVER_NAME,
            "--set",
            "PrivateAccess",
            "--clear",
        ])
        .await;
    assert!(!conflict.status.success());
    assert_no_tokens(
        &String::from_utf8_lossy(&conflict.stderr),
        &["PrivateAccess", LOCAL_LABEL],
        "conflict",
    );
    assert_eq!(std::fs::read(store.path()).unwrap(), before);
    // Check again when displaying, including keys added since the write.
    keys.save_api_key("openai", LOCAL_LABEL).unwrap();
    let out = env.run_cli(&show).await;
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert_no_tokens(
        &String::from_utf8_lossy(&out.stderr),
        &[LOCAL_LABEL],
        "protected label",
    );
    keys.remove_api_key("openai").unwrap();
    assert!(env.run_cli(&show).await.status.success());
    for global in [
        format!("{base}enabled = false\n"),
        base.replace("oauth = true", "oauth = false"),
        base.replace("/mcp\"", "/changed\""),
    ] {
        std::fs::write(&config, global).unwrap();
        std::fs::write(env.workspace.join("opencode.toml"), &base).unwrap();
        for args in [&show[..], &set[..]] {
            let out = env.run_cli(args).await;
            assert!(!out.status.success());
            assert!(out.stdout.is_empty());
            assert_no_tokens(
                &String::from_utf8_lossy(&out.stderr),
                &[LOCAL_LABEL],
                "inactive registration",
            );
        }
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
    }
    std::fs::write(&config, base).unwrap();
    auth.tokens.expires_at = Some(1);
    store.write_server(SERVER_NAME, &auth).unwrap();
    let expired = env.run_cli(&show).await;
    assert!(!expired.status.success());
    assert!(expired.stdout.is_empty());
    assert_no_tokens(
        &String::from_utf8_lossy(&expired.stderr),
        &[LOCAL_LABEL],
        "expired account",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_label_stays_offline_private_and_bound_through_no_tty_reauthentication() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);
    let show = ["mcp", "label", SERVER_NAME];
    let set = ["mcp", "label", SERVER_NAME, "--set", LOCAL_LABEL];
    let clear = ["mcp", "label", SERVER_NAME, "--clear"];
    let missing = env.run_cli(&set).await;
    assert!(!missing.status.success());
    assert!(!env.auth_store_path().exists());
    assert_eq!(mock.with(|s| s.requests), 0);

    assert!(login_with_browser(&env, 20).await.0.success());
    let first = read_token_store(&env);
    let observed = mock.with(|s| s.requests);
    let shown = env.run_cli(&show).await;
    assert!(shown.status.success());
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout).trim(),
        "No local label set."
    );
    let changed = env.run_cli(&set).await;
    assert!(changed.status.success());
    assert!(!String::from_utf8_lossy(&changed.stdout).contains(LOCAL_LABEL));
    let labeled = read_token_store(&env);
    assert_eq!(labeled["servers"], first["servers"]);
    assert_regular_store(&env.auth_store_path());
    assert_eq!(mock.with(|s| s.requests), observed);
    let (status, stdout, stderr) = login_with_browser(&env, 20).await;
    assert!(status.success());
    assert!(!format!("{stdout}{stderr}").contains(LOCAL_LABEL));
    let mut second = read_token_store(&env);
    assert_ne!(
        first["servers"][SERVER_NAME]["tokens"],
        second["servers"][SERVER_NAME]["tokens"]
    );
    assert_regular_store(&env.auth_store_path());
    let observed = mock.with(|s| s.requests);
    let shown = env.run_cli(&show).await;
    assert!(shown.status.success());
    assert_eq!(String::from_utf8_lossy(&shown.stdout).trim(), LOCAL_LABEL);
    assert_eq!(mock.with(|s| s.requests), observed);
    for args in [
        &["auth", "list", "--json"][..],
        &["mcp", "list", "--json"][..],
    ] {
        let out = env.run_cli(args).await;
        assert!(out.status.success());
        assert_no_tokens(
            &String::from_utf8_lossy(&out.stdout),
            &[LOCAL_LABEL],
            "unrelated listing",
        );
        assert_no_tokens(
            &String::from_utf8_lossy(&out.stderr),
            &[LOCAL_LABEL],
            "listing diagnostics",
        );
    }
    let observed = mock.with(|s| s.requests);
    assert!(env.run_cli(&clear).await.status.success());
    assert!(second.as_object_mut().unwrap().remove("labels").is_some());
    assert_eq!(read_token_store(&env), second);
    assert!(env.run_cli(&set).await.status.success());
    assert_eq!(mock.with(|s| s.requests), observed);
    // Force an ordinary silent refresh. An expired account cannot be
    // labeled or displayed until a separate command rotates its grant.
    let store = opencode_integrations::mcp::OAuthTokenStore::new(env.auth_store_path());
    let mut expired = store.read_server(SERVER_NAME).unwrap().unwrap();
    expired.tokens.expires_at = Some(1);
    store.write_server(SERVER_NAME, &expired).unwrap();
    assert!(!env.run_cli(&show).await.status.success());
    assert_eq!(mock.with(|s| s.requests), observed);
    let refreshed = env.run_cli(&["mcp", "list", "--json"]).await;
    assert!(refreshed.status.success());
    assert_no_tokens(
        &String::from_utf8_lossy(&refreshed.stdout),
        &[LOCAL_LABEL],
        "refresh",
    );
    let account = store.read_server(SERVER_NAME).unwrap().unwrap();
    assert_ne!(account.tokens.access_token, expired.tokens.access_token);
    assert_eq!(
        store
            .server_label(SERVER_NAME, &account)
            .unwrap()
            .as_deref(),
        Some(LOCAL_LABEL)
    );
    assert!(env
        .run_cli(&["mcp", "logout", SERVER_NAME])
        .await
        .status
        .success());
    assert!(!env.auth_store_path().exists());
    assert!(!env.run_cli(&show).await.status.success());
    assert!(!mock.with(|s| s.sent_label));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_mcp_receipts_keep_selected_login_and_revocation_but_hide_credential_echoes() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);
    let keys =
        opencode_integrations::config::AuthStore::new(env.data_home.join("opencode-rs/auth.toml"));
    keys.save_api_key("openai", "data-home").unwrap();
    keys.save_api_key("anthropic", SERVER_NAME).unwrap();
    for _ in 0..2 {
        let (status, stdout, stderr) = login_with_browser(&env, 20).await;
        assert!(status.success());
        assert!(stdout.contains("Signed in to MCP server"));
        assert_no_tokens(
            &format!("{stdout}{stderr}"),
            &[SERVER_NAME, "data-home"],
            "protected sign-in",
        );
    }
    assert_regular_store(&env.auth_store_path());
    mock.with(|state| state.revoke_status = 500);
    let out = env.run_cli(&["mcp", "logout", SERVER_NAME]).await;
    assert!(out.status.success());
    let receipt = String::from_utf8_lossy(&out.stdout);
    assert!(
        receipt.contains("local tokens deleted") && receipt.contains("token revocation failed")
    );
    assert_no_tokens(&receipt, &[SERVER_NAME, "data-home"], "protected sign-out");
    assert_no_tokens(
        &String::from_utf8_lossy(&out.stderr),
        &[SERVER_NAME, "data-home"],
        "sign-out progress",
    );
    assert!(!env.auth_store_path().exists());
    mock.with(|state| {
        assert_eq!(state.authorize_queries.len(), 2);
        assert_eq!(state.token_forms.len(), 2);
        assert_eq!(state.revoke_forms.len(), 1);
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_re_authentication_replaces_the_stored_tokens_and_keeps_0600() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);

    let (status, stdout, stderr) = login_with_browser(&env, 20).await;
    assert_eq!(
        status.code(),
        Some(0),
        "first login\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let first = read_token_store(&env);
    let first_access = first["servers"]["protected"]["tokens"]["access_token"]
        .as_str()
        .expect("first access token")
        .to_owned();
    let first_refresh = first["servers"]["protected"]["tokens"]["refresh_token"]
        .as_str()
        .expect("first refresh token")
        .to_owned();

    // Sign in again while tokens already exist: the stored entry is replaced.
    let (status, stdout, stderr) = login_with_browser(&env, 20).await;
    assert_eq!(
        status.code(),
        Some(0),
        "re-authentication\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stderr.contains(
            "Stored OAuth tokens for MCP server `protected` will be replaced when sign-in succeeds."
        ),
        "stderr explains that existing tokens are replaced: {stderr}"
    );
    let replaced = read_token_store(&env);
    let second_access = replaced["servers"]["protected"]["tokens"]["access_token"]
        .as_str()
        .expect("second access token")
        .to_owned();
    let second_refresh = replaced["servers"]["protected"]["tokens"]["refresh_token"]
        .as_str()
        .expect("second refresh token")
        .to_owned();
    assert_ne!(
        first_access, second_access,
        "re-auth replaces the access token"
    );
    assert_ne!(
        first_refresh, second_refresh,
        "re-auth replaces the refresh token"
    );
    assert_eq!(
        replaced["servers"]
            .as_object()
            .expect("servers object")
            .len(),
        1,
        "re-authentication keeps one entry for the server"
    );
    assert_regular_store(&env.auth_store_path());
    assert_no_tokens(
        &format!("{stdout}\n{stderr}"),
        &[
            &first_access,
            &first_refresh,
            &second_access,
            &second_refresh,
        ],
        "re-authentication output",
    );
    mock.with(|state| {
        assert!(
            state.registration_requests.len() >= 2,
            "a fresh ephemeral loopback redirect re-registers the client: {:?}",
            state.registration_requests.len()
        );
        assert_eq!(
            state.authorize_queries.len(),
            2,
            "two authorization requests"
        );
        assert_eq!(state.token_forms.len(), 2, "two code exchanges");
    });
}

// ---------------------------------------------------------------------------
// 3. `mcp logout` still signs out locally when revocation fails
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closed_mcp_receipts_distinguish_local_and_remote_effects_without_repeating_them() {
    let cases = [
        (Some(200), "The token was revoked and local tokens were deleted but printing failed."),
        (Some(500), "Local tokens were deleted but revocation and printing failed. Review the remote account."),
        (None, "Local tokens were deleted without revocation but printing failed. Review the remote account."),
    ];
    for (response, message) in cases {
        let env = TestEnv::new();
        let mock = MockServer::start().await;
        env.write_oauth_config(&mock.base);
        let store = opencode_integrations::mcp::OAuthTokenStore::new(env.auth_store_path());
        let mut running = RunningAuth::spawn(
            &env,
            &[
                "mcp",
                "auth",
                SERVER_NAME,
                "--no-browser",
                "--timeout",
                "20",
            ],
        )
        .await;
        let timeout = Duration::from_secs(20);
        let url = running.read_auth_url(timeout).await;
        // The callback is still pending, so this always closes the pipe
        // before the CLI has a chance to write its success receipt.
        drop(running.stdout.take().unwrap());
        let (_, status, _) = tokio::task::spawn_blocking(move || simulate_browser(&url))
            .await
            .unwrap();
        assert_eq!(status, 200);
        let (exit, stdout, stderr) = running.finish(timeout).await;
        assert_eq!(exit.code(), Some(1));
        assert!(stdout.is_empty() && !stderr.contains("panicked"));
        assert_eq!(
            stderr.lines().last(),
            Some("error: MCP sign-in succeeded and tokens were saved but printing failed.")
        );
        let mut stored = store.read_server(SERVER_NAME).unwrap().unwrap();
        let access = &stored.tokens.access_token;
        let refresh = stored.tokens.refresh_token.as_deref().unwrap();
        assert_no_tokens(
            &stderr,
            &[access, refresh, "auth-code-cli-secret-2"],
            "sign-in",
        );
        mock.with(|state| {
            assert_eq!(state.token_forms.len(), 1);
            assert!(state.access_tokens.contains(access));
            if let Some(code) = response {
                state.revoke_status = code;
            }
        });
        if response.is_none() {
            stored.discovery = None;
            store.write_server(SERVER_NAME, &stored).unwrap();
        }
        let mut other = stored.clone();
        other.tokens.access_token = "synthetic-unrelated".into();
        other.tokens.refresh_token = None;
        store.write_server("other", &other).unwrap();
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let child = env
            .command(&["mcp", "logout", SERVER_NAME])
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let logout = tokio::time::timeout(timeout, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(logout.status.code(), Some(1));
        assert!(logout.stdout.is_empty());
        let error = String::from_utf8(logout.stderr).unwrap();
        assert_eq!(error.lines().last().unwrap(), format!("error: {message}"));
        assert!(!error.contains("panicked"));
        assert_no_tokens(
            &error,
            &[access, refresh, "synthetic-unrelated"],
            "sign-out",
        );
        assert!(store.read_server(SERVER_NAME).unwrap().is_none());
        assert!(store.read_server("other").unwrap().as_ref() == Some(&other));
        mock.with(|state| {
            assert_eq!(state.token_forms.len(), 1);
            assert_eq!(state.revoke_forms.len(), usize::from(response.is_some()));
            assert_eq!(
                state.refresh_tokens.contains_key(refresh),
                response != Some(200)
            );
            if let Some(form) = state.revoke_forms.first() {
                assert!(form["token"] == refresh);
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_logout_preserves_replacement_during_revocation() {
    for (response, strict) in [(200, false), (500, false), (200, true)] {
        let env = TestEnv::new();
        let mock = MockServer::start().await;
        env.write_oauth_config(&mock.base);
        let (status, _, _) = login_with_browser(&env, 20).await;
        assert!(status.success());
        let store = opencode_integrations::mcp::OAuthTokenStore::new(env.auth_store_path());
        let old = store.read_server(SERVER_NAME).unwrap().unwrap();
        let mut next = old.clone();
        next.tokens.access_token = "synthetic-newer".into();
        next.tokens.refresh_token = Some("synthetic-next-refresh".into());
        let (arrived, waiting) = tokio::sync::oneshot::channel();
        let (resume, held) = tokio::sync::oneshot::channel();
        mock.with(|state| {
            state.revoke_status = response;
            state.revocation_gate = Some((arrived, held));
        });
        let update = async {
            tokio::time::timeout(Duration::from_secs(10), waiting)
                .await
                .unwrap()
                .unwrap();
            store.write_server(SERVER_NAME, &next).unwrap();
            store.write_server("other", &next).unwrap();
            let disk = std::fs::read(store.path()).unwrap();
            resume.send(()).unwrap();
            disk
        };
        let args: &[&str] = if strict {
            &[
                "auth",
                "logout",
                "--mcp",
                SERVER_NAME,
                "--require-revocation",
            ]
        } else {
            &["mcp", "logout", SERVER_NAME]
        };
        let (logout, before) = tokio::join!(env.run_cli(args), update);
        assert_eq!(logout.status.code(), Some(1));
        assert!(logout.stdout.is_empty());
        let error = String::from_utf8_lossy(&logout.stderr);
        assert!(error.contains("sign-in changed"), "{error}");
        assert_no_tokens(
            &error,
            &[
                &old.tokens.access_token,
                old.tokens.refresh_token.as_deref().unwrap(),
                &next.tokens.access_token,
                next.tokens.refresh_token.as_deref().unwrap(),
            ],
            "stale logout",
        );
        assert_eq!(std::fs::read(store.path()).unwrap(), before);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_logout_deletes_local_tokens_even_when_revocation_fails() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);
    let (status, stdout, stderr) = login_with_browser(&env, 20).await;
    assert_eq!(
        status.code(),
        Some(0),
        "login\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let store_path = env.auth_store_path();
    assert!(store_path.is_file());
    let stored = read_token_store(&env);
    let refresh_token = stored["servers"]["protected"]["tokens"]["refresh_token"]
        .as_str()
        .expect("stored refresh token")
        .to_owned();
    let access_token = stored["servers"]["protected"]["tokens"]["access_token"]
        .as_str()
        .expect("stored access token")
        .to_owned();

    // Make the authorization server reject RFC 7009 revocation.
    mock.with(|state| state.revoke_status = 500);
    let logout = env.run_cli(&["mcp", "logout", "protected"]).await;
    let out = String::from_utf8_lossy(&logout.stdout).into_owned();
    let err = String::from_utf8_lossy(&logout.stderr).into_owned();
    assert_eq!(
        logout.status.code(),
        Some(0),
        "local sign-out succeeds\nstdout:\n{out}\nstderr:\n{err}"
    );
    assert!(
        out.contains("Signed out of MCP server `protected` locally: local tokens deleted"),
        "stdout reports the local sign-out: {out}"
    );
    assert!(
        out.contains("token revocation failed"),
        "stdout is honest that revocation failed: {out}"
    );
    assert_no_tokens(
        &format!("{out}\n{err}"),
        &[&access_token, &refresh_token],
        "failed-revocation logout output",
    );
    assert_eq!(
        mock.with(|state| state.revoke_forms.len()),
        1,
        "a revocation request was attempted"
    );
    assert!(
        !store_path.exists(),
        "local tokens are deleted even though revocation failed"
    );

    // Token store cleanup is idempotent: a second logout is a clean not-found.
    let again = env.run_cli(&["mcp", "logout", "protected"]).await;
    assert_eq!(
        again.status.code(),
        Some(1),
        "second logout is a clean not-found"
    );
    assert!(again.stdout.is_empty());
    let err = String::from_utf8_lossy(&again.stderr);
    assert!(
        err.contains("no stored OAuth tokens for MCP server `protected`"),
        "stderr: {err}"
    );
    assert!(!err.contains("panicked"), "stderr: {err}");
}

// ---------------------------------------------------------------------------
// 3. Expiring access token is refreshed silently and rotation is persisted
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_list_refreshes_an_expiring_token_and_persists_rotation() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    // expires_in=1 is inside the 30 s refresh leeway, so the next connect refreshes.
    mock.with(|state| state.expires_in = 1);
    env.write_oauth_config(&mock.base);
    let (status, stdout, stderr) = login_with_browser(&env, 20).await;
    assert_eq!(
        status.code(),
        Some(0),
        "login\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let store_path = env.auth_store_path();
    let initial = read_token_store(&env);
    let initial_refresh = initial["servers"]["protected"]["tokens"]["refresh_token"]
        .as_str()
        .expect("initial refresh token")
        .to_owned();
    assert_eq!(
        initial["servers"]["protected"]["tokens"]["access_token"],
        json!("cli-access-token-3")
    );
    assert_eq!(initial_refresh, "cli-refresh-token-3");
    // The initial token (expires_in=1) is already inside the refresh leeway; the
    // refreshed token gets a normal lifetime so the post-connect auth state is
    // `authorized` rather than immediately expiring again.
    mock.with(|state| state.expires_in = 3600);

    // `mcp list` connects: the expiring token is refreshed first.
    let listed = env.run_cli(&["mcp", "list", "--json"]).await;
    let list_text = String::from_utf8_lossy(&listed.stdout).into_owned();
    let list_err = String::from_utf8_lossy(&listed.stderr).into_owned();
    assert_eq!(
        listed.status.code(),
        Some(0),
        "mcp list after refresh\nstdout:\n{list_text}\nstderr:\n{list_err}"
    );
    let payload: Value = serde_json::from_str(list_text.trim()).expect("mcp list JSON");
    let server = &payload["servers"][0];
    assert_eq!(
        server["connected"],
        json!(true),
        "refreshed token connects: {payload}"
    );
    assert_eq!(
        server["auth"]["state"],
        json!("authorized"),
        "payload: {payload}\nstderr: {list_err}"
    );

    let forms = mock.with(|state| state.token_forms.clone());
    let refresh = forms
        .iter()
        .find(|form| form.get("grant_type").map(String::as_str) == Some("refresh_token"))
        .unwrap_or_else(|| panic!("expected a refresh_token grant, got: {forms:?}"));
    assert_eq!(
        refresh.get("refresh_token").map(String::as_str),
        Some(initial_refresh.as_str()),
        "the stored refresh token was presented"
    );
    assert_eq!(
        refresh.get("client_id").map(String::as_str),
        Some("cli-client-1")
    );
    assert_eq!(
        refresh.get("resource").map(String::as_str),
        Some(format!("{}{MCP_PATH}", mock.base).as_str()),
        "the RFC 8707 resource indicator is sent on refresh"
    );
    mock.with(|state| {
        assert!(
            state.mcp_requests.iter().any(|request| {
                request.method == "initialize"
                    && request.authorization.as_deref() == Some("Bearer cli-access-token-4")
            }),
            "the MCP initialize request uses the refreshed access token: {:?}",
            state.mcp_requests
        );
    });

    // Rotated tokens are persisted to the same 0600 store.
    let rotated = read_token_store(&env);
    assert_eq!(
        rotated["servers"]["protected"]["tokens"]["access_token"],
        json!("cli-access-token-4")
    );
    assert_eq!(
        rotated["servers"]["protected"]["tokens"]["refresh_token"],
        json!("cli-refresh-token-4")
    );
    assert_regular_store(&store_path);
    assert_no_tokens(
        &format!("{list_text}\n{list_err}"),
        &[
            "cli-access-token-3",
            "cli-refresh-token-3",
            "cli-access-token-4",
            "cli-refresh-token-4",
        ],
        "mcp list output after refresh",
    );
}

// ---------------------------------------------------------------------------
// 4. `--no-browser` timeout: clean error, listener closed, nothing stored
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_no_browser_times_out_cleanly_closes_loopback_and_stores_nothing() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);

    let mut running = RunningAuth::spawn(
        &env,
        &["mcp", "auth", SERVER_NAME, "--no-browser", "--timeout", "1"],
    )
    .await;
    let url = running.read_auth_url(Duration::from_secs(20)).await;
    let callback_uri = parse_query(&url)
        .get("redirect_uri")
        .cloned()
        .expect("the authorization URL carries the loopback redirect_uri");
    let callback_port: u16 = callback_uri
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("unexpected redirect_uri: {callback_uri}"));

    // Do NOT follow the URL: wait for the 1-second callback timeout.
    let (status, stdout, stderr) = running.finish(Duration::from_secs(15)).await;
    assert_eq!(
        status.code(),
        Some(1),
        "timeout exits 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.is_empty(),
        "timeout emits no success output: {stdout}"
    );
    assert!(
        stderr.contains("sign-in timed out after 1 second"),
        "stderr reports the clean timeout: {stderr}"
    );
    assert!(!stderr.contains("Waiting for sign-in"));
    assert!(!stderr.contains('\x1b') && !stderr.replace("\r\n", "\n").contains('\r'));
    assert_eq!(stderr.matches(&url).count(), 1);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert!(
        !env.auth_store_path().exists(),
        "a timed-out flow stores no tokens"
    );
    // The loopback listener was dropped: the port can be bound again.
    let rebound = std::net::TcpListener::bind(("127.0.0.1", callback_port));
    assert!(
        rebound.is_ok(),
        "the loopback callback listener must be closed after timeout (port {callback_port})"
    );
}

// ---------------------------------------------------------------------------
// 5. Ctrl-C cancels the pending flow (exit 130) and closes the loopback
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_ctrl_c_cancels_cleanly_exits_130_and_closes_loopback() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);

    let mut running = RunningAuth::spawn(
        &env,
        &[
            "mcp",
            "auth",
            SERVER_NAME,
            "--no-browser",
            "--timeout",
            "60",
        ],
    )
    .await;
    let url = running.read_auth_url(Duration::from_secs(20)).await;
    let callback_uri = parse_query(&url)
        .get("redirect_uri")
        .cloned()
        .expect("the authorization URL carries the loopback redirect_uri");
    let callback_port: u16 = callback_uri
        .strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("unexpected redirect_uri: {callback_uri}"));

    let pid = running.child.id().expect("child pid");
    let signal = std::process::Command::new("kill")
        .arg("-INT")
        .arg(pid.to_string())
        .status()
        .expect("send SIGINT with kill");
    assert!(signal.success(), "kill -INT succeeded");

    let (status, stdout, stderr) = running.finish(Duration::from_secs(15)).await;
    assert_eq!(
        status.code(),
        Some(130),
        "Ctrl-C exits 130\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.is_empty(),
        "cancelled sign-in emits no success output: {stdout}"
    );
    assert!(
        stderr.contains("OAuth sign-in cancelled; no tokens were stored."),
        "stderr reports the cancellation: {stderr}"
    );
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    assert!(
        !env.auth_store_path().exists(),
        "a cancelled flow stores no tokens"
    );
    let rebound = std::net::TcpListener::bind(("127.0.0.1", callback_port));
    assert!(
        rebound.is_ok(),
        "the loopback callback listener must be closed after Ctrl-C (port {callback_port})"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn required_revocation_preserves_the_saved_account_until_the_server_confirms() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);
    let (status, _, _) = login_with_browser(&env, 20).await;
    assert!(status.success());
    let store = opencode_integrations::mcp::OAuthTokenStore::new(env.auth_store_path());
    let original = store.read_server(SERVER_NAME).unwrap().unwrap();
    let secrets = [
        original.tokens.access_token.as_str(),
        original.tokens.refresh_token.as_deref().unwrap(),
        &mock.base,
    ];
    let strict = ["mcp", "logout", SERVER_NAME, "--require-revocation"];
    let alias = [
        "auth",
        "logout",
        "--mcp",
        SERVER_NAME,
        "--require-revocation",
    ];
    let mut no_endpoint = original.clone();
    no_endpoint.discovery = None;
    store.write_server(SERVER_NAME, &no_endpoint).unwrap();
    let mut expected_requests = 0;
    for (args, response) in [
        (&alias[..], None),
        (&strict[..], Some(500)),
        (&alias[..], Some(202)),
    ] {
        if let Some(code) = response {
            store.write_server(SERVER_NAME, &original).unwrap();
            mock.with(|state| state.revoke_status = code);
            expected_requests += 1;
        }
        let disk = std::fs::read(store.path()).unwrap();
        let logout = env.run_cli(args).await;
        let stderr = String::from_utf8_lossy(&logout.stderr);
        assert_eq!(logout.status.code(), Some(1), "{stderr}");
        assert!(logout.stdout.is_empty());
        assert!(
            stderr.contains("Remote revocation was not confirmed")
                && stderr.contains("No local sign-in was deleted"),
            "{stderr}"
        );
        assert_no_tokens(&stderr, &secrets, "required remote revocation");
        assert_eq!(std::fs::read(store.path()).unwrap(), disk);
        assert_eq!(mock.with(|s| s.revoke_forms.len()), expected_requests);
    }
    // A removed registration must not prevent revoking its reviewed saved sign-in.
    std::fs::remove_file(env.config_home.join("opencode-rs/config.toml")).unwrap();
    mock.with(|state| state.revoke_status = 200);
    let logout = env.run_cli(&alias).await;
    let stdout = String::from_utf8_lossy(&logout.stdout);
    let stderr = String::from_utf8_lossy(&logout.stderr);
    assert!(logout.status.success(), "{stderr}");
    assert!(stdout.contains("token revoked and local tokens deleted"));
    assert_no_tokens(
        &format!("{stdout}\n{stderr}"),
        &secrets,
        "successful remote revocation",
    );
    assert!(store.read_server(SERVER_NAME).unwrap().is_none());
    assert_eq!(mock.with(|s| s.revoke_forms.len()), expected_requests + 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_logout_mcp_without_strict_flag_keeps_local_removal_on_failure() {
    let env = TestEnv::new();
    let mock = MockServer::start().await;
    env.write_oauth_config(&mock.base);
    let (status, _, _) = login_with_browser(&env, 20).await;
    assert!(status.success());
    mock.with(|state| state.revoke_status = 500);
    let logout = env.run_cli(&["auth", "logout", "--mcp", SERVER_NAME]).await;
    assert!(logout.status.success());
    assert!(String::from_utf8_lossy(&logout.stdout).contains("token revocation failed"));
    assert!(!env.auth_store_path().exists());
    assert_eq!(mock.with(|s| s.revoke_forms.len()), 1);
}
