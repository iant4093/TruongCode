//! Shared helpers for the headless TUI end-to-end tests.
//!
//! The only helper here is [`MockCassetteServer`]: a small HTTP/1.1 server that
//! replays the repository's shared JSONL cassette format
//! (`{ "status": 200, "headers": {...}, "sse_frames": ["event: ...\ndata: ...\n\n", ...] }`,
//! one line per HTTP attempt, consumed in file order) over a local
//! `tokio::net::TcpListener` bound to an ephemeral `127.0.0.1` port. It records
//! every incoming request (method, path, headers and the full body read
//! according to `Content-Length`) so tests can assert on the exact wire payload.
//! No network, no API keys and no external processes are involved.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Split a successful SSE response into small writes so the provider sees
/// frames arrive across multiple reads, like a real network stream.
const WRITE_CHUNK_BYTES: usize = 53;

/// Upper bound on the request head we are willing to buffer while looking for
/// the end of the HTTP headers.
const MAX_HEADER_BYTES: usize = 256 * 1024;

/// One HTTP turn of a cassette file.
///
/// Mirrors the shared format documented in `AGENTS.md`; `headers` and
/// `sse_frames` are optional and default to empty.
#[derive(Debug, Clone, Deserialize)]
struct CassetteTurn {
    status: u16,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    sse_frames: Vec<String>,
}

/// One HTTP request captured by the mock server.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    /// HTTP method (expected to be `POST` for provider calls).
    pub method: String,
    /// Request target path (for example `/v1/messages`).
    pub path: String,
    /// Request headers keyed by lowercase name.
    pub headers: HashMap<String, String>,
    /// Full request body decoded as UTF-8.
    pub body: String,
}

impl RecordedRequest {
    /// Parse the recorded body as JSON.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|error| {
            panic!(
                "recorded request body is not valid JSON ({error}): {}",
                self.body
            )
        })
    }

    /// Look up a header by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

/// A replay server for the shared JSONL cassette format.
///
/// Bound to an ephemeral loopback port and ready-signalled before it is handed
/// to the caller, so provider construction can use [`MockCassetteServer::base_url`]
/// immediately. Call [`MockCassetteServer::shutdown`] at test end.
pub struct MockCassetteServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    remaining: Arc<Mutex<VecDeque<CassetteTurn>>>,
    accept_task: JoinHandle<()>,
}

type ResponseGate = (oneshot::Sender<()>, oneshot::Receiver<()>);
type FrameGate = (usize, ResponseGate);

impl MockCassetteServer {
    /// Load the cassette at `cassette_path`, bind an ephemeral `127.0.0.1` port
    /// and start accepting requests.
    pub async fn start(cassette_path: impl AsRef<Path>) -> Self {
        Self::start_with_gate(cassette_path, None).await
    }

    /// Record the first request, signal its arrival and wait for a test
    /// action before writing its response. Ordinary replays are unchanged.
    pub async fn start_with_gate(
        cassette_path: impl AsRef<Path>,
        gate: Option<ResponseGate>,
    ) -> Self {
        Self::start_with_gates(cassette_path, vec![gate]).await
    }

    /// Hold specific connections while independent requests are in flight.
    /// None and all connections after the supplied list respond immediately.
    pub async fn start_with_gates(
        cassette_path: impl AsRef<Path>,
        gates: Vec<Option<ResponseGate>>,
    ) -> Self {
        Self::start_with_frame_gates(
            cassette_path,
            gates.into_iter().map(|gate| gate.map(|g| (0, g))).collect(),
        )
        .await
    }

    /// Hold a connection before the headers (0) or after a precise number
    /// of complete SSE frames. The test controls when the stream continues.
    pub async fn start_with_frame_gates(
        cassette_path: impl AsRef<Path>,
        gates: Vec<Option<FrameGate>>,
    ) -> Self {
        let turns = load_cassette(cassette_path.as_ref());
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind cassette mock listener");
        let address = listener
            .local_addr()
            .expect("read cassette mock listener address");
        let remaining = Arc::new(Mutex::new(VecDeque::from(turns)));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (ready_sender, ready_receiver) = oneshot::channel();
        let accept_task = tokio::spawn(run_server(
            listener,
            Arc::clone(&remaining),
            Arc::clone(&requests),
            ready_sender,
            gates.into_iter(),
        ));
        ready_receiver
            .await
            .expect("cassette mock server should signal readiness");
        Self {
            base_url: format!("http://{address}"),
            requests,
            remaining,
            accept_task,
        }
    }

    /// Base URL (for example `http://127.0.0.1:54321`) to hand to the provider.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Every request received so far, in arrival order.
    pub fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    /// Number of requests received so far.
    pub fn request_count(&self) -> usize {
        self.requests.lock().expect("requests lock").len()
    }

    /// Number of cassette turns that have not been consumed yet.
    pub fn remaining_turns(&self) -> usize {
        self.remaining.lock().expect("turns lock").len()
    }

    /// Stop accepting connections and wait for the accept loop to finish.
    pub async fn shutdown(self) {
        self.accept_task.abort();
        let _ = self.accept_task.await;
    }
}

fn load_cassette(path: &Path) -> Vec<CassetteTurn> {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("failed to read cassette {}: {error}", path.display()));
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            serde_json::from_str::<CassetteTurn>(line).unwrap_or_else(|error| {
                panic!(
                    "invalid cassette line {} in {}: {error}",
                    index + 1,
                    path.display()
                )
            })
        })
        .collect()
}

async fn run_server(
    listener: TcpListener,
    turns: Arc<Mutex<VecDeque<CassetteTurn>>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    ready: oneshot::Sender<()>,
    mut gates: std::vec::IntoIter<Option<FrameGate>>,
) {
    // The listener is already bound; signal readiness right before accepting.
    let _ = ready.send(());
    loop {
        let Ok((stream, _peer)) = listener.accept().await else {
            break;
        };
        let turns = Arc::clone(&turns);
        let requests = Arc::clone(&requests);
        let gate = gates.next().flatten();
        tokio::spawn(async move {
            if let Err(error) = handle_connection(stream, turns, requests, gate).await {
                eprintln!("cassette mock connection failed: {error}");
            }
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    turns: Arc<Mutex<VecDeque<CassetteTurn>>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    gate: Option<FrameGate>,
) -> std::io::Result<()> {
    let Some(request) = read_request(&mut stream).await? else {
        return Ok(());
    };
    requests.lock().expect("requests lock").push(request);

    let turn = {
        let mut queue = turns.lock().expect("turns lock");
        queue.pop_front()
    };
    let turn = turn.unwrap_or_else(|| CassetteTurn {
        // Non-retryable status so an unexpected extra request fails fast
        // instead of burning the provider's retry backoff.
        status: 400,
        headers: HashMap::new(),
        sse_frames: vec![
            r#"{"type":"error","error":{"type":"test_error","message":"cassette exhausted"}}"#
                .to_owned(),
        ],
    });
    let gate = match gate {
        Some((0, (arrived, release))) => {
            let _ = arrived.send(());
            let _ = release.await;
            None
        }
        other => other,
    };
    write_turn(&mut stream, &turn, gate).await?;
    stream.shutdown().await?;
    Ok(())
}

pub(crate) async fn read_request(
    stream: &mut TcpStream,
) -> std::io::Result<Option<RecordedRequest>> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut scratch = [0u8; 2048];
    let header_end = loop {
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            break position + 4;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Ok(None);
        }
        let read = stream.read(&mut scratch).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&scratch[..read]);
    };

    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut pieces = request_line.split_whitespace();
    let method = pieces.next().unwrap_or_default().to_owned();
    let path = pieces.next().unwrap_or_default().to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut scratch).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&scratch[..read]);
    }
    body.truncate(content_length);
    Ok(Some(RecordedRequest {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

/// Keep short cassettes paced, but avoid thousands of OS timer ticks on
/// large tool inputs. One response shares its timer budget across a gate.
#[derive(Default)]
pub(crate) struct SsePacing {
    timed_writes: usize,
}

impl SsePacing {
    pub(crate) fn chunks<'a>(
        &'a mut self,
        body: &'a [u8],
    ) -> impl Iterator<Item = (&'a [u8], bool)> + 'a {
        body.chunks(WRITE_CHUNK_BYTES).map(|chunk| {
            let delay = self.timed_writes < 64;
            self.timed_writes += usize::from(delay);
            (chunk, delay)
        })
    }

    async fn write_sse(&mut self, stream: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
        for (chunk, delay) in self.chunks(payload) {
            stream.write_all(chunk).await?;
            stream.flush().await?;
            if delay {
                tokio::time::sleep(Duration::from_millis(1)).await;
            } else {
                tokio::task::yield_now().await;
            }
        }
        Ok(())
    }
}

async fn write_turn(
    stream: &mut TcpStream,
    turn: &CassetteTurn,
    gate: Option<FrameGate>,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        turn.status,
        reason_phrase(turn.status)
    );
    let mut has_content_type = false;
    for (name, value) in &turn.headers {
        if name.eq_ignore_ascii_case("content-length") || name.eq_ignore_ascii_case("connection") {
            continue;
        }
        if name.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !has_content_type {
        let content_type = if turn.status == 200 {
            "text/event-stream"
        } else {
            "application/json"
        };
        head.push_str(&format!("content-type: {content_type}\r\n"));
    }
    head.push_str("connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;

    let payload = turn.sse_frames.concat();
    if turn.status == 200 {
        let mut pacing = SsePacing::default();
        let mut body = payload.as_bytes();
        if let Some((count, (arrived, release))) = gate {
            assert!(
                count < turn.sse_frames.len(),
                "missing SSE frame after gate"
            );
            let split = turn.sse_frames[..count].iter().map(String::len).sum();
            let (first, rest) = body.split_at(split);
            pacing.write_sse(stream, first).await?;
            let _ = arrived.send(());
            let _ = release.await;
            body = rest;
        }
        pacing.write_sse(stream, body).await?;
    } else {
        // Non-2xx turns use `sse_frames` as raw response-body fragments.
        stream.write_all(payload.as_bytes()).await?;
        stream.flush().await?;
    }
    Ok(())
}
