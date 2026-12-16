//! End-to-end tests for the desktop host: a real [`AppRuntime`] built on the
//! shared `opencode-tui` runtime, a scripted loopback Anthropic SSE provider,
//! and an in-memory [`RecordingSink`] standing in for the Tauri event emitter.
//!
//! No network, no API keys and no external processes: the provider is a local
//! `TcpListener` replaying hand-written SSE frames, and every test uses its
//! own `tempfile::TempDir` for workspace/config/auth/state roots.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::message::{Message, MessagePart, Role, ToolResultImage};
use opencode_core::mode::AgentMode;
use opencode_core::permission::PermissionAction;
use opencode_core::permission::PermissionDecision;
use opencode_core::permission::{PermissionEffect, PermissionScope};
use opencode_core::provider::ReasoningEffort;
use opencode_integrations::config::{load_config, ConfigPaths};
use serde_json::{json, Value};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{
    get_ipc_response, mock_builder, mock_context, noop_assets, MockRuntime, INVOKE_KEY,
};
use tauri::webview::InvokeRequest;
use tauri::{Listener, Manager, WebviewWindow, WebviewWindowBuilder};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;

use crate::app::{AppRuntime, DesktopOptions};
use crate::bridge::test_support::{wait_for_event, RecordingSink};
use crate::bridge::{EventSink, TauriEventSink};
use crate::dto::{PermissionPatternDto, ReviewSource, WorkspaceSnapshot};
use crate::questions::{
    PendingQuestion, QuestionAnswerInput, QuestionBroker, QuestionEventSink, QuestionResolution,
    QuestionResolved, TauriQuestionSink,
};
use crate::settings::{McpKeyValueInput, McpServerInput};
use crate::setup::{read_global_config, KeySource};

/// Provider env var name used by the test catalog; unique so the host
/// environment cannot accidentally supply a key.
const TEST_API_KEY_ENV: &str = "TRUONGCODE_DESKTOP_TEST_API_KEY";
const TEST_MODEL: &str = "test-model";
const CHEAP_MODEL: &str = "cheap-model";
const EVENT_TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Scripted loopback Anthropic provider
// ---------------------------------------------------------------------------

fn sse(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

fn message_start() -> String {
    sse(
        "message_start",
        json!({
            "type": "message_start",
            "message": {
                "id": "msg_desktop_test",
                "type": "message",
                "role": "assistant",
                "model": TEST_MODEL,
                "content": [],
                "stop_reason": null,
                "stop_sequence": null,
                "usage": {
                    "input_tokens": 25,
                    "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0,
                    "output_tokens": 1,
                },
            },
        }),
    )
}

fn message_delta(stop_reason: &str, output_tokens: u32) -> String {
    sse(
        "message_delta",
        json!({
            "type": "message_delta",
            "delta": {"stop_reason": stop_reason, "stop_sequence": null},
            "usage": {"output_tokens": output_tokens},
        }),
    )
}

fn message_stop() -> String {
    sse("message_stop", json!({"type": "message_stop"}))
}

/// One assistant text turn: `text_delta` frames followed by `end_turn`.
fn text_turn(text: &str) -> Vec<String> {
    let midpoint = text.len().saturating_div(2);
    let (first, second) = text.split_at(midpoint);
    vec![
        message_start(),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""},
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": first},
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": second},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        message_delta("end_turn", 15),
        message_stop(),
    ]
}

/// One assistant tool-use turn calling the built-in `write` tool.
fn write_tool_turn(path: &str, content: &str) -> Vec<String> {
    let arguments =
        serde_json::to_string(&json!({"path": path, "content": content})).expect("tool args");
    vec![
        message_start(),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_desktop_write",
                    "name": "write",
                    "input": {},
                },
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": arguments},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        message_delta("tool_use", 22),
        message_stop(),
    ]
}

/// One OpenAI-compatible Chat Completions streaming turn (for custom provider
/// `openai_compat` runtime tests; the Anthropic-shaped `text_turn` above does
/// not parse through that adapter).
fn openai_text_turn(text: &str) -> Vec<String> {
    let chunk = |delta: Value, finish: Value| {
        format!(
            "data: {}\n\n",
            json!({
                "id": "chatcmpl-test",
                "object": "chat.completion.chunk",
                "created": 1_734_134_400u64,
                "model": "custom-model",
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
            })
        )
    };
    vec![
        chunk(json!({"role": "assistant", "content": ""}), Value::Null),
        chunk(json!({"content": text}), Value::Null),
        chunk(json!({}), json!("stop")),
        "data: [DONE]\n\n".to_owned(),
    ]
}

/// One assistant tool-use turn calling the built-in `bash` tool (T19 shell
/// pattern-rule live-apply test).
fn bash_tool_turn(command: &str) -> Vec<String> {
    let arguments = serde_json::to_string(&json!({"command": command})).expect("bash args");
    vec![
        message_start(),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_desktop_bash",
                    "name": "bash",
                    "input": {},
                },
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": arguments},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        message_delta("tool_use", 22),
        message_stop(),
    ]
}

/// One assistant tool-use turn calling the built-in `skill` loader tool (T33).
fn skill_tool_turn(id: &str) -> Vec<String> {
    let arguments = serde_json::to_string(&json!({"id": id})).expect("skill args");
    vec![
        message_start(),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_desktop_skill",
                    "name": "skill",
                    "input": {},
                },
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": arguments},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        message_delta("tool_use", 22),
        message_stop(),
    ]
}

/// One assistant tool-use turn calling the built-in `subagent` tool (T41).
fn subagent_tool_turn(prompt: &str) -> Vec<String> {
    let arguments = serde_json::to_string(&json!({"prompt": prompt})).expect("subagent args");
    vec![
        message_start(),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_desktop_subagent",
                    "name": "subagent",
                    "input": {},
                },
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": arguments},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        message_delta("tool_use", 22),
        message_stop(),
    ]
}

/// One assistant tool-use turn calling the built-in `subagent` tool with
/// `agent: "general"` (T47).
fn general_tool_turn(prompt: &str) -> Vec<String> {
    tool_use_turn(
        "toolu_desktop_general",
        "subagent",
        &json!({"prompt": prompt, "agent": "general"}),
    )
}

/// One assistant tool-use turn calling any named tool with JSON arguments
/// (T43 question tests and generic tool-call scenarios).
fn tool_use_turn(call_id: &str, name: &str, arguments: &Value) -> Vec<String> {
    let arguments = serde_json::to_string(arguments).expect("tool args");
    vec![
        message_start(),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": call_id,
                    "name": name,
                    "input": {},
                },
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": arguments},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        message_delta("tool_use", 22),
        message_stop(),
    ]
}

/// One assistant tool-use turn calling the desktop-only `question` tool (T43).
fn question_tool_turn(call_id: &str, arguments: &Value) -> Vec<String> {
    tool_use_turn(call_id, "question", arguments)
}

/// The two-question T43 fixture used by the runtime and IPC tests: one
/// single-select with descriptions, one multi-select.
fn two_question_args() -> Value {
    json!({
        "questions": [
            {
                "question": "Which framework should we use?",
                "header": "Framework",
                "options": [
                    {"label": "React", "description": "Component UI"},
                    {"label": "Svelte", "description": "Compiler UI"}
                ]
            },
            {
                "question": "Which features do you want?",
                "options": [
                    {"label": "Auth"},
                    {"label": "Billing"},
                    {"label": "Search"}
                ],
                "multiple": true
            }
        ]
    })
}

/// Valid answers for [`two_question_args`]: Svelte + Auth/Search + custom SSO.
fn two_question_answers() -> Vec<QuestionAnswerInput> {
    vec![
        QuestionAnswerInput {
            selected: vec![1],
            custom: None,
        },
        QuestionAnswerInput {
            selected: vec![0, 2],
            custom: Some("SSO".to_owned()),
        },
    ]
}

/// One scripted provider response.
pub(crate) struct ScriptedTurn {
    frames: Vec<String>,
    delay: Duration,
}

impl ScriptedTurn {
    pub(crate) fn new(frames: Vec<String>) -> Self {
        Self {
            frames,
            delay: Duration::ZERO,
        }
    }

    fn delayed(frames: Vec<String>, delay: Duration) -> Self {
        Self { frames, delay }
    }
}

/// Loopback Anthropic-compatible SSE provider consuming [`ScriptedTurn`]s in
/// order. Requests whose body carries the detached-titling system prompt are
/// answered immediately with a mock title and never consume a scripted turn.
pub(crate) struct MockProvider {
    pub(crate) base_url: String,
    requests: Arc<Mutex<Vec<String>>>,
    /// Raw HTTP request heads (incl. Authorization) for header assertions (T16).
    request_heads: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl MockProvider {
    pub(crate) async fn start(turns: Vec<ScriptedTurn>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock provider listener");
        let address = listener.local_addr().expect("mock provider address");
        let turns = Arc::new(Mutex::new(VecDeque::from(turns)));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let request_heads = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn(accept_connections(
            listener,
            turns,
            Arc::clone(&requests),
            Arc::clone(&request_heads),
        ));
        Self {
            base_url: format!("http://{address}"),
            requests,
            request_heads,
            task,
        }
    }

    fn request_count(&self) -> usize {
        match self.requests.lock() {
            Ok(guard) => guard.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }

    fn requests(&self) -> Vec<String> {
        match self.requests.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn request_heads(&self) -> Vec<String> {
        match self.request_heads.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    pub(crate) async fn shutdown(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

async fn accept_connections(
    listener: TcpListener,
    turns: Arc<Mutex<VecDeque<ScriptedTurn>>>,
    requests: Arc<Mutex<Vec<String>>>,
    request_heads: Arc<Mutex<Vec<String>>>,
) {
    loop {
        let Ok((stream, _peer)) = listener.accept().await else {
            break;
        };
        let turns = Arc::clone(&turns);
        let requests = Arc::clone(&requests);
        let request_heads = Arc::clone(&request_heads);
        tokio::spawn(async move {
            let _ = serve_connection(stream, turns, requests, request_heads).await;
        });
    }
}

async fn serve_connection(
    mut stream: TcpStream,
    turns: Arc<Mutex<VecDeque<ScriptedTurn>>>,
    requests: Arc<Mutex<Vec<String>>>,
    request_heads: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let Some((head, body)) = read_request(&mut stream).await? else {
        return Ok(());
    };
    if let Ok(mut guard) = requests.lock() {
        guard.push(body.clone());
    }
    if let Ok(mut guard) = request_heads.lock() {
        guard.push(head);
    }
    let turn = if body.contains("You create short titles") {
        Some(ScriptedTurn::new(text_turn("Mock session title")))
    } else {
        match turns.lock() {
            Ok(mut queue) => queue.pop_front(),
            Err(poisoned) => poisoned.into_inner().pop_front(),
        }
    };
    let Some(turn) = turn else {
        let payload = json!({
            "type": "error",
            "error": {"type": "test_error", "message": "mock provider exhausted"},
        })
        .to_string();
        let head = format!(
            "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            payload.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(payload.as_bytes()).await?;
        stream.flush().await?;
        let _ = stream.shutdown().await;
        return Ok(());
    };
    if !turn.delay.is_zero() {
        tokio::time::sleep(turn.delay).await;
    }
    let payload = turn.frames.concat();
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(payload.as_bytes()).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}

async fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<(String, String)>> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut scratch = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        if buffer.len() > 512 * 1024 {
            return Ok(None);
        }
        let read = stream.read(&mut scratch).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&scratch[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let content_length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.eq_ignore_ascii_case("content-length") {
                value.trim().parse().ok()
            } else {
                None
            }
        })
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
    Ok(Some((head, String::from_utf8_lossy(&body).into_owned())))
}

// ---------------------------------------------------------------------------
// Temporary workspace + auth/config fixture
// ---------------------------------------------------------------------------

pub(crate) struct WorkspaceFixture {
    _root: TempDir,
    workspace: PathBuf,
    paths: ConfigPaths,
    state_root: PathBuf,
}

impl WorkspaceFixture {
    pub(crate) fn new(base_url: &str) -> Self {
        Self::build(base_url, true)
    }

    fn without_auth(base_url: &str) -> Self {
        Self::build(base_url, false)
    }

    fn build(base_url: &str, seed_auth: bool) -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_root = root.path().join("state-home");
        for dir in [&workspace, &config_home, &data_home, &state_root] {
            std::fs::create_dir_all(dir).expect("create temp directory");
        }
        let models_path = root.path().join("models.toml");
        write_models(&models_path, base_url);
        write_project_config(&workspace);
        let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
            .with_model_catalog(&models_path);
        let fixture = Self {
            _root: root,
            workspace,
            paths,
            state_root,
        };
        if seed_auth {
            fixture.seed_auth();
        }
        fixture
    }

    fn seed_auth(&self) {
        self.paths
            .auth_store()
            .save_api_key("anthropic", "desktop-test-key")
            .expect("seed temp auth.toml");
    }

    pub(crate) fn options(&self) -> DesktopOptions {
        DesktopOptions::for_workspace(&self.workspace)
            .with_paths(self.paths.clone())
            .with_state_root(&self.state_root)
    }

    /// T67 OAuth tests: the injected config/data paths (data_dir holds
    /// `mcp-oauth.json` when `XDG_DATA_HOME` points at its parent).
    pub(crate) fn paths(&self) -> &ConfigPaths {
        &self.paths
    }

    fn add_workspace(&self, name: &str) -> PathBuf {
        let workspace = self
            .workspace
            .parent()
            .expect("workspace has a parent")
            .join(name);
        std::fs::create_dir_all(&workspace).expect("create second workspace");
        write_project_config(&workspace);
        workspace
    }

    fn write_workspace_file(&self, name: &str, content: &str) {
        std::fs::write(self.workspace.join(name), content).expect("write workspace file");
    }

    fn read_workspace_file(&self, name: &str) -> String {
        std::fs::read_to_string(self.workspace.join(name)).expect("read workspace file")
    }
}

fn write_models(path: &Path, base_url: &str) {
    let base = base_url.trim_end_matches('/');
    let catalog = format!(
        "[[providers]]\n\
         id = \"anthropic\"\n\
         kind = \"anthropic\"\n\
         base_url = \"{base}\"\n\
         api_key_env = \"{TEST_API_KEY_ENV}\"\n\n\
         [[models]]\n\
         id = \"{TEST_MODEL}\"\n\
         provider = \"anthropic\"\n\
         context_window = 200000\n\
         max_output = 16384\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 1.0\n\
         output_cost_per_mtok = 2.0\n\n\
         [[models]]\n\
         id = \"{CHEAP_MODEL}\"\n\
         provider = \"anthropic\"\n\
         context_window = 100000\n\
         max_output = 8192\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.5\n\
         output_cost_per_mtok = 1.0\n"
    );
    std::fs::write(path, catalog).expect("write models.toml");
}

fn write_project_config(workspace: &Path) {
    let config = format!(
        "default_model = \"{TEST_MODEL}\"\n\n\
         [agents.build]\n\
         model = \"{TEST_MODEL}\"\n\n\
         [agents.plan]\n\
         model = \"{TEST_MODEL}\"\n\n\
         [agents.explore]\n\
         model = \"{CHEAP_MODEL}\"\n"
    );
    std::fs::write(workspace.join("opencode.toml"), config).expect("write opencode.toml");
}

/// Two-provider catalog for T19 title-model tests: the main `anthropic`
/// provider at `main_url` (models `test-model` + `cheap-model`) and a separate
/// `titleprov` provider at `title_url` (model `title-model`). The project config
/// keeps `[agents.explore] model = "cheap-model"` so Automatic titling and the
/// dedicated title override are distinguishable.
fn write_title_provider_models(path: &Path, main_url: &str, title_url: &str) {
    let main = main_url.trim_end_matches('/');
    let title = title_url.trim_end_matches('/');
    let catalog = format!(
        "[[providers]]\n\
         id = \"anthropic\"\n\
         kind = \"anthropic\"\n\
         base_url = \"{main}\"\n\
         api_key_env = \"{TEST_API_KEY_ENV}\"\n\n\
         [[providers]]\n\
         id = \"titleprov\"\n\
         kind = \"anthropic\"\n\
         base_url = \"{title}\"\n\
         api_key_env = \"TRUONGCODE_DESKTOP_TEST_TITLE_API_KEY\"\n\n\
         [[models]]\n\
         id = \"{TEST_MODEL}\"\n\
         provider = \"anthropic\"\n\
         context_window = 200000\n\
         max_output = 16384\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 1.0\n\
         output_cost_per_mtok = 2.0\n\n\
         [[models]]\n\
         id = \"{CHEAP_MODEL}\"\n\
         provider = \"anthropic\"\n\
         context_window = 100000\n\
         max_output = 8192\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.5\n\
         output_cost_per_mtok = 1.0\n\n\
         [[models]]\n\
         id = \"title-model\"\n\
         provider = \"titleprov\"\n\
         context_window = 100000\n\
         max_output = 8192\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.2\n\
         output_cost_per_mtok = 0.8\n"
    );
    std::fs::write(path, catalog).expect("write two-provider models.toml");
}

/// Three-provider catalog for T41 subagent-model tests: appends an
/// `agentprov` provider (model `agent-model`) on top of
/// [`write_title_provider_models`]'s main + `titleprov` catalog.
fn write_subagent_provider_models(path: &Path, main_url: &str, agent_url: &str, title_url: &str) {
    write_title_provider_models(path, main_url, title_url);
    let agent = agent_url.trim_end_matches('/');
    let extra = format!(
        "\n[[providers]]\n\
         id = \"agentprov\"\n\
         kind = \"anthropic\"\n\
         base_url = \"{agent}\"\n\
         api_key_env = \"TRUONGCODE_DESKTOP_TEST_AGENT_API_KEY\"\n\n\
         [[models]]\n\
         id = \"agent-model\"\n\
         provider = \"agentprov\"\n\
         context_window = 100000\n\
         max_output = 8192\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.2\n\
         output_cost_per_mtok = 0.8\n"
    );
    let mut catalog = std::fs::read_to_string(path).expect("read two-provider catalog");
    catalog.push_str(&extra);
    std::fs::write(path, catalog).expect("write three-provider models.toml");
}

/// Four-provider catalog for T47 General subagent tests: appends a
/// `generalprov` provider (model `general-model`, its own env var) on top of
/// [`write_subagent_provider_models`]'s main + `agentprov` + `titleprov`
/// catalog.
fn write_general_provider_models(
    path: &Path,
    main_url: &str,
    general_url: &str,
    agent_url: &str,
    title_url: &str,
) {
    write_subagent_provider_models(path, main_url, agent_url, title_url);
    let general = general_url.trim_end_matches('/');
    let extra = format!(
        "\n[[providers]]\n\
         id = \"generalprov\"\n\
         kind = \"anthropic\"\n\
         base_url = \"{general}\"\n\
         api_key_env = \"TRUONGCODE_DESKTOP_TEST_GENERAL_API_KEY\"\n\n\
         [[models]]\n\
         id = \"general-model\"\n\
         provider = \"generalprov\"\n\
         context_window = 100000\n\
         max_output = 8192\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.2\n\
         output_cost_per_mtok = 0.8\n"
    );
    let mut catalog = std::fs::read_to_string(path).expect("read subagent catalog");
    catalog.push_str(&extra);
    std::fs::write(path, catalog).expect("write four-provider models.toml");
}

/// Project config with no `[agents.explore]` entry so the global subagent
/// model (or Automatic) governs the runtime.
fn write_project_config_without_explore(workspace: &Path) {
    let config = format!(
        "default_model = \"{TEST_MODEL}\"\n\n\
         [agents.build]\n\
         model = \"{TEST_MODEL}\"\n\n\
         [agents.plan]\n\
         model = \"{TEST_MODEL}\"\n"
    );
    std::fs::write(workspace.join("opencode.toml"), config).expect("write opencode.toml");
}

/// Seed a global config with the subagent permission allowed plus an optional
/// `[agents.explore] model`; unrelated keys are kept for preservation checks.
fn seed_subagent_global_config(fixture: &WorkspaceFixture, explore: Option<&str>) {
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config parent"),
    )
    .expect("create config dir");
    let mut text = String::from(
        "future_key = \"keep-me\"\n\
         reasoning_effort = \"high\"\n\n\
         [permissions]\n\
         subagent = \"allow\"\n",
    );
    if let Some(model) = explore {
        text.push_str(&format!("\n[agents.explore]\nmodel = \"{model}\"\n"));
    }
    std::fs::write(&fixture.paths.global_config, text).expect("write subagent global config");
}

/// Seed a global config with subagent/edit allowed plus optional
/// `[agents.explore]` and `[agents.general]` models (T47 tests).
fn seed_general_global_config(
    fixture: &WorkspaceFixture,
    explore: Option<&str>,
    general: Option<&str>,
) {
    seed_subagent_global_config(fixture, explore);
    let mut text =
        std::fs::read_to_string(&fixture.paths.global_config).expect("read subagent global config");
    if let Some(model) = general {
        text.push_str(&format!("\n[agents.general]\nmodel = \"{model}\"\n"));
    }
    std::fs::write(&fixture.paths.global_config, text).expect("write general global config");
}

/// Request bodies captured by a mock provider for detached title generation.
fn title_requests(provider: &MockProvider) -> Vec<String> {
    provider
        .requests()
        .into_iter()
        .filter(|body| body.contains("You create short titles"))
        .collect()
}

/// Request bodies captured by a mock provider excluding detached title calls.
fn non_title_requests(provider: &MockProvider) -> Vec<String> {
    provider
        .requests()
        .into_iter()
        .filter(|body| !body.contains("You create short titles"))
        .collect()
}

/// Whether a captured request body is an Explore child run. The child uses the
/// concise read-only Explore system prompt; parent requests only mention the
/// Explore subagent in their tool list, so the system-prompt prefix is the
/// unambiguous marker.
fn is_explore_child_request(body: &str) -> bool {
    body.contains("You are a read-only Explore subagent.")
}

/// `model` field of a captured Anthropic request body.
fn request_model(body: &str) -> String {
    let value: Value = serde_json::from_str(body).expect("request body is JSON");
    value["model"]
        .as_str()
        .expect("request body carries a model")
        .to_owned()
}

/// Whether a captured request body is a General child run (the General child
/// uses the concise write-capable system prompt; parent requests only mention
/// the general agent in their tool schema).
fn is_general_child_request(body: &str) -> bool {
    body.contains("You are a General subagent.")
}

/// Tool names advertised in a captured Anthropic request body, in order.
fn request_tool_names(body: &str) -> Vec<String> {
    let value: Value = serde_json::from_str(body).expect("request body is JSON");
    value["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Guided-setup fixture (no project config, two providers, unique env vars)
// ---------------------------------------------------------------------------

/// Provider env var names used by the setup catalog; unique so the host
/// environment cannot accidentally supply a key to these tests.
const SETUP_ANTHROPIC_ENV: &str = "TRUONGCODE_DESKTOP_SETUP_TEST_ANTHROPIC_KEY";
const SETUP_OPENAI_ENV: &str = "TRUONGCODE_DESKTOP_SETUP_TEST_OPENAI_KEY";
const SETUP_OPENAI_MODEL: &str = "gpt-setup-test";

/// A brand-new user's machine: an empty workspace with **no** `opencode.toml`
/// and no global config, pointed at a two-provider catalog whose keys only
/// come from the explicit auth file or a pasted key.
struct SetupFixture {
    _root: TempDir,
    workspace: PathBuf,
    paths: ConfigPaths,
    state_root: PathBuf,
}

impl SetupFixture {
    fn new(base_url: &str) -> Self {
        Self::build(base_url, false)
    }

    /// Fixture whose catalog also contains the bundled `opencode` free-models
    /// provider with a zero-cost `big-pickle` model (T16 runtime test).
    fn with_opencode(base_url: &str) -> Self {
        Self::build(base_url, true)
    }

    fn build(base_url: &str, with_opencode: bool) -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_root = root.path().join("state-home");
        for dir in [&workspace, &config_home, &data_home, &state_root] {
            std::fs::create_dir_all(dir).expect("create temp directory");
        }
        let models_path = root.path().join("models.toml");
        let base = base_url.trim_end_matches('/');
        let catalog = format!(
            "[[providers]]\n\
             id = \"anthropic\"\n\
             kind = \"anthropic\"\n\
             base_url = \"{base}\"\n\
             api_key_env = \"{SETUP_ANTHROPIC_ENV}\"\n\n\
             [[providers]]\n\
             id = \"openai\"\n\
             kind = \"openai_compat\"\n\
             base_url = \"{base}/v1\"\n\
             api_key_env = \"{SETUP_OPENAI_ENV}\"\n\n\
             [[models]]\n\
             id = \"{TEST_MODEL}\"\n\
             provider = \"anthropic\"\n\
             context_window = 200000\n\
             max_output = 16384\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 1.0\n\
             output_cost_per_mtok = 2.0\n\n\
             [[models]]\n\
             id = \"{CHEAP_MODEL}\"\n\
             provider = \"anthropic\"\n\
             context_window = 100000\n\
             max_output = 8192\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 0.5\n\
             output_cost_per_mtok = 1.0\n\n\
             [[models]]\n\
             id = \"{SETUP_OPENAI_MODEL}\"\n\
             provider = \"openai\"\n\
             context_window = 128000\n\
             max_output = 8192\n\
             supports_thinking = false\n\
             supports_caching = false\n\
             input_cost_per_mtok = 1.0\n\
             output_cost_per_mtok = 4.0\n"
        );
        let catalog = if with_opencode {
            let extra = format!(
                "\n[[providers]]\nid = \"opencode\"\nkind = \"openai_compat\"\nbase_url = \"{base}/v1\"\napi_key_env = \"OPENCODE_API_KEY\"\n\n[[models]]\nid = \"big-pickle\"\nprovider = \"opencode\"\ncontext_window = 200000\nmax_output = 32000\nsupports_thinking = false\nsupports_caching = false\ninput_cost_per_mtok = 0.0\noutput_cost_per_mtok = 0.0\n"
            );
            format!("{catalog}{extra}")
        } else {
            catalog
        };
        std::fs::write(&models_path, catalog).expect("write models.toml");
        let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
            .with_model_catalog(&models_path);
        Self {
            _root: root,
            workspace,
            paths,
            state_root,
        }
    }

    fn options(&self) -> DesktopOptions {
        DesktopOptions::for_workspace(&self.workspace)
            .with_paths(self.paths.clone())
            .with_state_root(&self.state_root)
    }

    fn auth(&self) -> opencode_integrations::config::AuthStore {
        self.paths.auth_store()
    }

    fn workspace_arg(&self) -> String {
        self.workspace.to_string_lossy().into_owned()
    }

    fn canonical_workspace(&self) -> PathBuf {
        opencode_tui::runtime::canonicalize_workspace(&self.workspace)
            .expect("canonicalize setup workspace")
    }

    fn global_config(&self) -> Option<String> {
        std::fs::read_to_string(&self.paths.global_config).ok()
    }
}

// ---------------------------------------------------------------------------
// Runtime helpers
// ---------------------------------------------------------------------------

async fn start_runtime(fixture: &WorkspaceFixture) -> (AppRuntime, Arc<RecordingSink>) {
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = AppRuntime::start(fixture.options(), event_sink).await;
    (runtime, sink)
}

async fn wait_for_requests(provider: &MockProvider, count: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if provider.request_count() >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "mock provider did not receive {count} request(s)"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// T78: wait until the provider has received `count` **turn** requests,
/// ignoring detached title-generation calls (which never consume a scripted
/// turn). Needed when a finished turn's title call could otherwise satisfy a
/// raw request count before a newly started concurrent turn reaches the wire.
async fn wait_for_turn_requests(provider: &MockProvider, count: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let seen = provider
            .requests()
            .into_iter()
            .filter(|body| !body.contains("You create short titles"))
            .count();
        if seen >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "mock provider did not receive {count} turn request(s)"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_until_idle(runtime: &AppRuntime, timeout: Duration) -> WorkspaceSnapshot {
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = runtime.bootstrap().await.expect("bootstrap while waiting");
        // T70: wait until no turn is running anywhere (displayed or hidden).
        if !snapshot.busy && snapshot.running_session_ids.is_empty() {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "runtime stayed busy");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Persisted title for one session. The detached titler writes the store and
/// emits `SessionUpdated`; the in-memory active-session snapshot used by
/// `bootstrap()` is not retroactively rewritten, so title assertions read the
/// persisted session list.
async fn persisted_title(runtime: &AppRuntime, session_id: Uuid) -> Option<String> {
    runtime
        .list_sessions()
        .await
        .expect("list sessions")
        .into_iter()
        .find(|session| session.id == session_id)
        .map(|session| session.title)
}

async fn wait_for_turn_finished(
    sink: &RecordingSink,
    session_id: Uuid,
    timeout: Duration,
) -> AgentEvent {
    wait_for_event(
        sink,
        |event| {
            matches!(
                event,
                AgentEvent::TurnFinished { session_id: id, .. } if *id == session_id
            )
        },
        timeout,
    )
    .await
    .expect("turn_finished event")
}

fn event_index(events: &[AgentEvent], predicate: impl Fn(&AgentEvent) -> bool) -> Option<usize> {
    events.iter().position(predicate)
}

// ---------------------------------------------------------------------------
// Startup resilience
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_api_key_is_a_clean_startup_error_that_bootstrap_can_retry() {
    let fixture = WorkspaceFixture::without_auth("http://127.0.0.1:9");
    let (runtime, sink) = start_runtime(&fixture).await;

    let error = runtime
        .bootstrap()
        .await
        .expect_err("missing API key must surface as a clean error");
    assert!(
        error.contains("TruongCode could not start its local runtime"),
        "error names the startup step: {error}"
    );
    assert!(
        error.contains("no API key found for provider `anthropic`"),
        "error explains the missing key: {error}"
    );
    assert!(
        error.contains(TEST_API_KEY_ENV),
        "error names the env var to set: {error}"
    );
    assert!(
        error.contains("auth set anthropic"),
        "error offers the CLI auth command: {error}"
    );

    // Every other command reports the same clean error instead of panicking.
    let sessions_error = runtime
        .list_sessions()
        .await
        .expect_err("no runtime to list sessions from");
    assert!(sessions_error.contains("no API key"), "{sessions_error}");
    let prompt_error = runtime
        .send_prompt("hello")
        .await
        .expect_err("no runtime to run a prompt");
    assert!(prompt_error.contains("no API key"), "{prompt_error}");

    // Fixing auth and calling bootstrap again recovers without a restart.
    fixture.seed_auth();
    let snapshot = runtime
        .bootstrap()
        .await
        .expect("bootstrap recovers after auth is fixed");
    assert_eq!(snapshot.model_id, TEST_MODEL);
    assert_eq!(snapshot.mode, AgentMode::Build);
    assert!(snapshot.session.is_none());
    assert!(snapshot.sessions.is_empty());
    assert!(snapshot.messages.is_empty());
    assert_eq!(snapshot.models.len(), 2);
    assert!(
        snapshot.workspace_path.ends_with("/workspace"),
        "normalized workspace path: {}",
        snapshot.workspace_path
    );
    assert!(snapshot.warnings.is_empty());
    assert!(
        sink.events().is_empty(),
        "no agent events are emitted by startup"
    );

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_startup_workspace_is_reported_cleanly() {
    let fixture = WorkspaceFixture::new("http://127.0.0.1:9");
    let missing = fixture
        .workspace
        .parent()
        .expect("workspace parent")
        .join("does-not-exist");
    let options = DesktopOptions::for_workspace(&missing)
        .with_paths(fixture.paths.clone())
        .with_state_root(&fixture.state_root);
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(options, sink).await;

    let error = runtime
        .bootstrap()
        .await
        .expect_err("a missing workspace is a clean startup error");
    assert!(
        error.contains("cannot resolve the workspace directory"),
        "{error}"
    );
    runtime.shutdown().await;
}

// ---------------------------------------------------------------------------
// Event bridge + full turn
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_prompt_streams_agent_events_and_completes_a_turn() {
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("Hello from the runtime"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let initial = runtime.bootstrap().await.expect("initial bootstrap");
    assert_eq!(initial.mode, AgentMode::Build);
    assert_eq!(initial.model_id, TEST_MODEL);
    assert!(initial.session.is_none());

    let accepted = runtime
        .send_prompt("say hello")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;

    let created = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::SessionCreated { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("session_created event forwarded");
    match created {
        AgentEvent::SessionCreated {
            session_id: id,
            model_id,
            mode,
            parent_id,
            workspace_path,
            ..
        } => {
            assert_eq!(id, session_id);
            assert_eq!(model_id, TEST_MODEL);
            assert_eq!(mode, AgentMode::Build);
            assert_eq!(parent_id, None);
            assert!(
                workspace_path.ends_with("/workspace"),
                "workspace_path: {workspace_path}"
            );
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 1);
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // Detached titling runs after the turn; its SessionUpdated event is also
    // forwarded through the bridge.
    let updated = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::SessionUpdated { title: Some(_), .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("session_updated event forwarded");
    match updated {
        AgentEvent::SessionUpdated { title, .. } => {
            assert_eq!(title.as_deref(), Some("Mock session title"));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!snapshot.busy);
    assert_eq!(snapshot.session.as_ref().map(|s| s.id), Some(session_id));
    let sessions = runtime.list_sessions().await.expect("list sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, session_id);
    assert_eq!(sessions[0].model_id, TEST_MODEL);
    assert_eq!(sessions[0].mode, AgentMode::Build);
    assert_eq!(sessions[0].title, "Mock session title");
    assert!(sessions[0].parent_id.is_none());
    assert!(sessions[0].created_at > 0);
    assert!(sessions[0].updated_at >= sessions[0].created_at);

    // Transcript round-trips through the DTOs in display order.
    let user_message = snapshot
        .messages
        .iter()
        .find(|message| message.role == opencode_core::message::Role::User)
        .expect("user message in transcript");
    assert_eq!(
        user_message.parts,
        vec![opencode_core::message::MessagePart::text("say hello")]
    );
    let assistant_text: String = snapshot
        .messages
        .iter()
        .filter(|message| message.role == opencode_core::message::Role::Assistant)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            opencode_core::message::MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(assistant_text, "Hello from the runtime");

    let events = sink.events();
    let text_index = event_index(&events, |event| {
        matches!(
            event,
            AgentEvent::TextDelta { delta, .. } if delta.contains("Hello")
        )
    })
    .expect("text_delta forwarded");
    let step_index = event_index(&events, |event| {
        matches!(event, AgentEvent::StepFinished { step: 1, .. })
    })
    .expect("step_finished forwarded");
    let finish_index = event_index(&events, |event| {
        matches!(
            event,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        )
    })
    .expect("turn_finished forwarded");
    assert!(text_index < step_index);
    assert!(step_index < finish_index);
    let concatenated: String = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(concatenated, "Hello from the runtime");
    match &events[step_index] {
        AgentEvent::StepFinished {
            model_id,
            usage,
            cost_usd,
            ..
        } => {
            assert_eq!(model_id, TEST_MODEL);
            assert_eq!(usage.input_tokens, 25);
            assert_eq!(usage.output_tokens, 15);
            assert!(*cost_usd > 0.0, "cost should be computed by the runtime");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    // The provider saw exactly two requests: the turn plus the detached title
    // call; both carry the configured API key.
    assert_eq!(provider.request_count(), 2);
    for body in provider.requests() {
        assert!(body.contains("say hello") || body.contains("You create short titles"));
    }

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T58 — snapshot redo + session import
// ---------------------------------------------------------------------------

/// Wait for a matching event that appears at or after `from` in the recording
/// sink (unlike `wait_for_event`, which always returns the first match overall).
async fn wait_for_event_after(
    sink: &RecordingSink,
    from: usize,
    predicate: impl Fn(&AgentEvent) -> bool,
    timeout: Duration,
) -> Option<AgentEvent> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(event) = sink
            .events()
            .into_iter()
            .skip(from)
            .find(|event| predicate(event))
        {
            return Some(event);
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Drive one prompt whose scripted turn calls the `write` tool, allow the
/// permission prompt and wait for the turn to finish and the host to go idle.
/// Returns the session id the prompt ran in.
async fn drive_write_turn(
    runtime: &AppRuntime,
    sink: &RecordingSink,
    prompt: &str,
    _path: &str,
    _content: &str,
) -> Uuid {
    let mark = sink.events().len();
    let accepted = runtime.send_prompt(prompt).await.expect("prompt accepted");
    let requested = wait_for_event_after(
        sink,
        mark,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .unwrap_or_else(|| panic!("permission request for `{prompt}`"));
    let request_id = match requested {
        AgentEvent::PermissionRequested { request } => request.id,
        other => panic!("unexpected event: {other:?}"),
    };
    runtime
        .reply_permission(&request_id.to_string(), PermissionDecision::Allow)
        .await
        .expect("permission allowed");
    let finished = wait_for_event_after(
        sink,
        mark,
        |event| {
            matches!(
                event,
                AgentEvent::TurnFinished { session_id, .. } if *session_id == accepted.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .unwrap_or_else(|| panic!("turn finished for `{prompt}`"));
    assert!(
        matches!(
            finished,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        ),
        "turn `{prompt}` did not complete: {finished:?}"
    );
    let idle = wait_until_idle(runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy, "runtime must be idle after `{prompt}`");
    accepted.session_id
}

fn png_1x1_base64() -> String {
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg=="
        .to_owned()
}

fn import_file_path(fixture: &WorkspaceFixture) -> PathBuf {
    fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME)
}

fn snapshot_rows(fixture: &WorkspaceFixture, session_id: Uuid) -> usize {
    let repository =
        opencode_storage::repository::SqliteRepository::open(import_file_path(fixture))
            .expect("open shared repository");
    repository
        .list_snapshots(session_id)
        .expect("list snapshot rows")
        .len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redo_snapshot_restores_the_pre_undo_state_and_cycles_with_undo() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("redo.txt", "v1\n")),
        ScriptedTurn::new(text_turn("First edit done.")),
        ScriptedTurn::new(write_tool_turn("redo.txt", "v2\n")),
        ScriptedTurn::new(text_turn("Second edit done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("redo.txt", "v0\n");
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_id = drive_write_turn(&runtime, &sink, "edit one", "redo.txt", "v1\n").await;
    drive_write_turn(&runtime, &sink, "edit two", "redo.txt", "v2\n").await;
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v2\n");
    assert_eq!(snapshot_rows(&fixture, session_id), 2);

    // Undo the two edits one snapshot at a time.
    let undone = runtime
        .undo_snapshot(Some(&session_id.to_string()))
        .await
        .expect("undo the second edit");
    assert_eq!(undone.session_id, session_id);
    assert_eq!(undone.restored_files, vec!["redo.txt".to_owned()]);
    assert_eq!((undone.undo_available, undone.redo_available), (1, 1));
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v1\n");

    let undone_again = runtime
        .undo_snapshot(None)
        .await
        .expect("undo the first edit");
    assert_eq!(
        (undone_again.undo_available, undone_again.redo_available),
        (0, 2)
    );
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");

    // Bottom of the stack: repeat undo is idempotent and does not grow redo.
    let bottom = runtime
        .undo_snapshot(None)
        .await
        .expect("idempotent repeat undo at the oldest snapshot");
    assert_eq!(bottom.restored_files, vec!["redo.txt".to_owned()]);
    assert_eq!((bottom.undo_available, bottom.redo_available), (0, 2));
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");

    let redone = runtime
        .redo_snapshot(None)
        .await
        .expect("redo the first edit");
    assert_eq!(redone.session_id, session_id);
    assert_eq!(redone.restored_files, vec!["redo.txt".to_owned()]);
    assert_eq!((redone.undo_available, redone.redo_available), (1, 1));
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v1\n");

    let redone_again = runtime
        .redo_snapshot(None)
        .await
        .expect("redo the second edit");
    assert_eq!(
        (redone_again.undo_available, redone_again.redo_available),
        (2, 0)
    );
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v2\n");

    let empty = runtime
        .redo_snapshot(None)
        .await
        .expect_err("empty redo stack");
    assert_eq!(empty, "Nothing to redo.");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v2\n");

    // Full undo -> redo -> undo cycle keeps working.
    runtime.undo_snapshot(None).await.expect("undo after redo");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v1\n");
    runtime.redo_snapshot(None).await.expect("redo after undo");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v2\n");
    runtime
        .undo_snapshot(None)
        .await
        .expect("undo again after redo");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v1\n");

    // Redo points are ephemeral: the persisted snapshot table only holds the
    // two real pre-edit rows, and the workspace `.git` was never touched.
    assert_eq!(snapshot_rows(&fixture, session_id), 2);
    assert!(!fixture.workspace.join(".git").exists());

    // Malformed and unknown ids fail cleanly for redo as well.
    let malformed = runtime
        .redo_snapshot(Some("not-a-uuid"))
        .await
        .expect_err("malformed session id");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    let unknown = runtime
        .redo_snapshot(Some(&Uuid::new_v4().to_string()))
        .await
        .expect_err("unknown session id");
    assert!(unknown.contains("was not found"), "{unknown}");

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redo_is_refused_while_busy_cleared_by_a_new_turn_and_refused_after_shutdown() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("redo.txt", "v1\n")),
        ScriptedTurn::new(text_turn("Edit done.")),
        ScriptedTurn::delayed(text_turn("slow reply"), Duration::from_secs(2)),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("redo.txt", "v0\n");
    let (runtime, sink) = start_runtime(&fixture).await;

    drive_write_turn(&runtime, &sink, "edit", "redo.txt", "v1\n").await;
    let undone = runtime.undo_snapshot(None).await.expect("undo");
    assert_eq!(undone.redo_available, 1);
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");

    // Start a slow turn: redo is refused while busy (the turn is not cancelled).
    let accepted = runtime
        .send_prompt("wait a moment")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 3, EVENT_TIMEOUT).await;
    let busy = runtime
        .redo_snapshot(None)
        .await
        .expect_err("redo while busy");
    assert!(
        busy.contains("cannot redo while a turn is running; cancel the turn first"),
        "{busy}"
    );
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");

    assert!(runtime.cancel_turn().await.expect("cancel the slow turn"));
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // Accepting the new turn invalidated the pending redo point.
    let cleared = runtime
        .redo_snapshot(None)
        .await
        .expect_err("invalidated redo");
    assert_eq!(cleared, "Nothing to redo.");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");
    // Undo history survives the invalidation (undo at the bottom is idempotent).
    let still_undoable = runtime
        .undo_snapshot(None)
        .await
        .expect("undo history intact");
    assert_eq!(
        (still_undoable.undo_available, still_undoable.redo_available),
        (0, 0),
        "bottom undo after invalidation re-restores idempotently without a redo point"
    );
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");
    assert_eq!(snapshot_rows(&fixture, accepted.session_id), 1);

    runtime.shutdown().await;
    let shut_redo = runtime
        .redo_snapshot(None)
        .await
        .expect_err("redo after shutdown");
    assert!(shut_redo.contains("has been shut down"), "{shut_redo}");
    let shut_undo = runtime
        .undo_snapshot(None)
        .await
        .expect_err("undo after shutdown");
    assert!(shut_undo.contains("has been shut down"), "{shut_undo}");
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_agent_edit_invalidates_redo_and_undo_walks_the_new_branch() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("redo.txt", "v1\n")),
        ScriptedTurn::new(text_turn("Edit one.")),
        ScriptedTurn::new(write_tool_turn("redo.txt", "v2\n")),
        ScriptedTurn::new(text_turn("Edit two.")),
        ScriptedTurn::new(write_tool_turn("redo.txt", "v3\n")),
        ScriptedTurn::new(text_turn("Edit three.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("redo.txt", "v0\n");
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_id = drive_write_turn(&runtime, &sink, "edit one", "redo.txt", "v1\n").await;
    drive_write_turn(&runtime, &sink, "edit two", "redo.txt", "v2\n").await;
    runtime.undo_snapshot(None).await.expect("undo edit two");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v1\n");

    // A new agent edit from the undone state changes the branch: redo is gone.
    drive_write_turn(&runtime, &sink, "edit three", "redo.txt", "v3\n").await;
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v3\n");
    let invalidated = runtime
        .redo_snapshot(None)
        .await
        .expect_err("new edit cleared redo");
    assert_eq!(invalidated, "Nothing to redo.");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v3\n");

    // Undo walks the new branch: v3 -> v1 (pre-edit-three) -> v0 (edit one),
    // skipping the abandoned v2 snapshot.
    let back = runtime.undo_snapshot(None).await.expect("undo edit three");
    assert_eq!(back.restored_files, vec!["redo.txt".to_owned()]);
    assert_eq!(back.redo_available, 1);
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v1\n");
    let back_again = runtime.undo_snapshot(None).await.expect("undo edit one");
    assert_eq!(
        (back_again.undo_available, back_again.redo_available),
        (0, 2)
    );
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");

    // Redo replays the surviving branch: v1, then v3 (never the abandoned v2).
    runtime.redo_snapshot(None).await.expect("redo to v1");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v1\n");
    runtime.redo_snapshot(None).await.expect("redo back to v3");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v3\n");
    assert_eq!(
        runtime.redo_snapshot(None).await.expect_err("empty"),
        "Nothing to redo."
    );
    assert_eq!(snapshot_rows(&fixture, session_id), 3);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redo_stack_is_cleared_by_a_workspace_switch() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("redo.txt", "v1\n")),
        ScriptedTurn::new(text_turn("Edit done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("redo.txt", "v0\n");
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_id = drive_write_turn(&runtime, &sink, "edit", "redo.txt", "v1\n").await;
    runtime.undo_snapshot(None).await.expect("undo");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");

    let second_workspace = fixture.add_workspace("redo-workspace-two");
    runtime
        .open_workspace(&second_workspace.to_string_lossy())
        .await
        .expect("switch workspace");
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("switch back");

    // The new runtime starts with an empty in-memory redo stack; undo rows are
    // still durable in SQLite, so undo remains available.
    let cleared = runtime
        .redo_snapshot(Some(&session_id.to_string()))
        .await
        .expect_err("workspace switch cleared redo");
    assert_eq!(cleared, "Nothing to redo.");
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");
    let undo = runtime
        .undo_snapshot(Some(&session_id.to_string()))
        .await
        .expect("undo history is durable across the switch");
    assert_eq!(undo.restored_files, vec!["redo.txt".to_owned()]);
    assert_eq!(fixture.read_workspace_file("redo.txt"), "v0\n");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// Build a rich export through the real T20 exporter: a session in the current
/// workspace with every part kind (text, reasoning + signature, tool call,
/// tool result, inline image, step meta, compaction).
async fn build_rich_export(runtime: &AppRuntime, fixture: &WorkspaceFixture) -> (Uuid, String) {
    let created = runtime.new_session().await.expect("new source session");
    let source_id = created.session.id;
    let repository =
        opencode_storage::repository::SqliteRepository::open(import_file_path(fixture))
            .expect("open shared repository");
    let user = Message {
        id: Uuid::new_v4(),
        session_id: source_id,
        role: Role::User,
        parts: vec![
            MessagePart::text("look at this"),
            MessagePart::image("image/png", png_1x1_base64(), Some("shot.png".to_owned())),
        ],
        created_at: 1_700_000_000_100,
    };
    let assistant = Message {
        id: Uuid::new_v4(),
        session_id: source_id,
        role: Role::Assistant,
        parts: vec![
            MessagePart::reasoning("thinking", Some("sig-1".to_owned())),
            MessagePart::tool_call("call-1", "write", json!({"path": "a.txt", "content": "hi"})),
            MessagePart::tool_result("call-1", "write", "Wrote a.txt", false, false),
            MessagePart::step_meta(TEST_MODEL, 10, 5, 2, 1, 0.25),
            MessagePart::compaction("summary of earlier", user.id),
            MessagePart::text("done"),
        ],
        created_at: 1_700_000_000_200,
    };
    repository
        .append_message(&user)
        .expect("append user message");
    repository
        .append_message(&assistant)
        .expect("append assistant message");
    repository
        .update_session_title(source_id, "Rich export")
        .expect("title source session");
    repository
        .update_session_mode(source_id, AgentMode::Plan)
        .expect("plan mode source session");
    // Let the wall clock tick so the imported session's `now` timestamps are
    // strictly newer than the just-bumped source `updated_at` and it lands
    // first in the newest-first session list deterministically.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let exported = runtime
        .export_session_json(Some(&source_id.to_string()))
        .await
        .expect("export rich session");
    (source_id, exported)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_session_json_round_trips_every_part_into_a_fresh_workspace_session() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let (source_id, exported) = build_rich_export(&runtime, &fixture).await;
    let original: serde_json::Value = serde_json::from_str(&exported).expect("parse export");
    let workspace_key = runtime.bootstrap().await.expect("bootstrap").workspace_path;

    let snapshot = runtime
        .import_session_json(&exported)
        .await
        .expect("import export");
    let imported = snapshot
        .session
        .clone()
        .expect("imported session is active");
    assert_ne!(
        imported.id, source_id,
        "import must create a new session id"
    );
    assert_eq!(imported.parent_id, None);
    assert_eq!(imported.title, "Rich export");
    assert_eq!(
        snapshot.workspace_path, workspace_key,
        "imports into the current workspace"
    );
    assert_eq!(imported.mode, AgentMode::Plan);
    assert_eq!(imported.model_id, TEST_MODEL);
    assert_eq!(snapshot.mode, AgentMode::Plan);
    assert_eq!(snapshot.messages.len(), 2);
    assert_eq!(
        snapshot.sessions.len(),
        2,
        "source kept, imported added, nothing overwritten"
    );
    assert_eq!(
        snapshot.sessions[0].id, imported.id,
        "imported session is newest"
    );

    let user = &snapshot.messages[0];
    let assistant = &snapshot.messages[1];
    let source_user_id = Uuid::parse_str(
        original["messages"][0]["id"]
            .as_str()
            .expect("source user id"),
    )
    .expect("source user uuid");
    let source_assistant_id = Uuid::parse_str(
        original["messages"][1]["id"]
            .as_str()
            .expect("source assistant id"),
    )
    .expect("source assistant uuid");
    assert_ne!(user.id, source_user_id, "message ids are freshly generated");
    assert_ne!(
        assistant.id, source_assistant_id,
        "message ids are freshly generated"
    );
    assert_eq!(user.role, Role::User);
    assert_eq!(assistant.role, Role::Assistant);
    assert_eq!(user.created_at, 1_700_000_000_100, "timestamps preserved");
    assert_eq!(
        assistant.created_at, 1_700_000_000_200,
        "timestamps preserved"
    );
    assert_eq!(
        user.parts,
        vec![
            MessagePart::text("look at this"),
            MessagePart::image("image/png", png_1x1_base64(), Some("shot.png".to_owned())),
        ]
    );
    assert!(matches!(
        &assistant.parts[0],
        MessagePart::Reasoning { text, signature: Some(signature) }
            if text == "thinking" && signature == "sig-1"
    ));
    assert!(matches!(
        &assistant.parts[1],
        MessagePart::ToolCall { call_id, name, arguments }
            if call_id == "call-1" && name == "write" && arguments["path"] == "a.txt"
    ));
    assert!(matches!(
        &assistant.parts[2],
        MessagePart::ToolResult { call_id, name, output, is_error: false, truncated: false, .. }
            if call_id == "call-1" && name == "write" && output == "Wrote a.txt"
    ));
    assert!(matches!(
        &assistant.parts[3],
        MessagePart::StepMeta { model_id, input_tokens: 10, output_tokens: 5, .. }
            if model_id == TEST_MODEL
    ));
    // The compaction pointer now targets the imported user message.
    assert!(matches!(
        &assistant.parts[4],
        MessagePart::Compaction { summary, compacted_up_to_message_id }
            if summary == "summary of earlier" && *compacted_up_to_message_id == user.id
    ));
    assert_eq!(assistant.parts[5], MessagePart::text("done"));
    // A fresh session starts without undo history.
    let no_undo = runtime
        .undo_snapshot(Some(&imported.id.to_string()))
        .await
        .expect_err("imported session has no snapshots");
    assert!(
        no_undo.contains("nothing to undo for this session"),
        "{no_undo}"
    );

    // Export the imported session again: metadata and every part match the
    // source export except fresh ids, the remapped compaction pointer and
    // session timestamps.
    let reexported = runtime
        .export_session_json(None)
        .await
        .expect("re-export imported session");
    let round_trip: serde_json::Value = serde_json::from_str(&reexported).expect("parse re-export");
    assert_eq!(round_trip["session"]["title"], original["session"]["title"]);
    assert_eq!(round_trip["session"]["mode"], original["session"]["mode"]);
    assert_eq!(
        round_trip["session"]["model_id"],
        original["session"]["model_id"]
    );
    assert_eq!(round_trip["workspace_path"], original["workspace_path"]);
    assert_eq!(round_trip["messages"].as_array().map(Vec::len), Some(2));
    let mut expected_parts = original["messages"][1]["parts"].clone();
    expected_parts[4]["compacted_up_to_message_id"] = json!(user.id.to_string());
    assert_eq!(round_trip["messages"][0]["role"], "user");
    assert_eq!(
        round_trip["messages"][0]["created_at"],
        1_700_000_000_100_i64
    );
    assert_eq!(
        round_trip["messages"][0]["parts"], original["messages"][0]["parts"],
        "text + image parts round-trip verbatim"
    );
    assert_eq!(round_trip["messages"][1]["role"], "assistant");
    assert_eq!(
        round_trip["messages"][1]["created_at"],
        1_700_000_000_200_i64
    );
    assert_eq!(
        round_trip["messages"][1]["parts"], expected_parts,
        "reasoning/tool/step parts round-trip; only the compaction pointer is remapped"
    );
    assert_ne!(
        round_trip["messages"][0]["id"], original["messages"][0]["id"],
        "exported re-import uses the fresh message ids"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_session_json_uses_exported_mode_and_model_only_when_valid_in_the_catalog() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let workspace_key = runtime.bootstrap().await.expect("bootstrap").workspace_path;

    // Unknown mode and unknown model fall back to the current mode/model; the
    // source workspace path and session id are ignored.
    let payload = json!({
        "session": {
            "id": "11111111-1111-4111-8111-111111111111",
            "parent_id": null,
            "title": "Elsewhere",
            "mode": "turbo",
            "model_id": "ghost-model",
            "created_at": 5,
            "updated_at": 6
        },
        "workspace_path": "/definitely/not/this/workspace",
        "messages": [
            { "role": "user", "parts": [{ "type": "text", "text": "hi" }], "created_at": 123 },
            { "role": "assistant", "parts": [{ "type": "text", "text": "hello" }], "created_at": 456 }
        ]
    });
    let snapshot = runtime
        .import_session_json(&payload.to_string())
        .await
        .expect("fallback import");
    let imported = snapshot.session.clone().expect("active imported session");
    assert_eq!(snapshot.workspace_path, workspace_key);
    assert_eq!(
        snapshot.mode,
        AgentMode::Build,
        "invalid mode falls back to current"
    );
    assert_eq!(
        snapshot.model_id, TEST_MODEL,
        "unknown model falls back to current"
    );
    assert_ne!(
        imported.id.to_string(),
        "11111111-1111-4111-8111-111111111111"
    );
    assert_eq!(imported.mode, AgentMode::Build);
    assert_eq!(imported.model_id, TEST_MODEL);
    assert_eq!(imported.title, "Elsewhere");
    assert_eq!(snapshot.messages.len(), 2);
    assert_eq!(snapshot.messages[0].created_at, 123);
    assert_eq!(snapshot.messages[1].created_at, 456);
    assert!(snapshot
        .sessions
        .iter()
        .all(|session| session.id != imported.id || session.title == "Elsewhere"));

    // A valid mode + catalog model with a usable provider key is adopted; the
    // runtime rebuilds to the imported model and the snapshot reports it.
    let valid = json!({
        "session": { "title": "Cheap plan", "mode": "plan", "model_id": CHEAP_MODEL },
        "workspace_path": "/elsewhere",
        "messages": [{ "role": "user", "parts": [{ "type": "text", "text": "plan it" }] }]
    });
    let snapshot = runtime
        .import_session_json(&valid.to_string())
        .await
        .expect("valid mode/model import");
    let imported = snapshot.session.clone().expect("active imported session");
    assert_eq!(imported.mode, AgentMode::Plan);
    assert_eq!(imported.model_id, CHEAP_MODEL);
    assert_eq!(snapshot.mode, AgentMode::Plan);
    assert_eq!(
        snapshot.model_id, CHEAP_MODEL,
        "active runtime follows the valid imported model"
    );
    assert_eq!(snapshot.messages.len(), 1);
    assert!(
        snapshot.messages[0].created_at > 0,
        "missing timestamp defaults to now"
    );

    // Now an unknown model falls back to the *current* (cheap) model.
    let fallback = json!({
        "session": { "title": "Fallback from cheap", "mode": "explore", "model_id": "nope" },
        "messages": []
    });
    let snapshot = runtime
        .import_session_json(&fallback.to_string())
        .await
        .expect("fallback to current cheap model");
    assert_eq!(snapshot.model_id, CHEAP_MODEL);
    assert_eq!(snapshot.mode, AgentMode::Explore);
    assert_eq!(snapshot.messages.len(), 0);
    assert_eq!(snapshot.sessions.len(), 3);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_rejects_invalid_payloads_atomically_and_refuses_while_busy() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow reply"),
        Duration::from_secs(2),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let valid = json!({
        "session": { "title": "Valid import", "mode": "build" },
        "workspace_path": "/elsewhere",
        "messages": [{ "role": "user", "parts": [{ "type": "text", "text": "imported" }] }]
    })
    .to_string();

    // Invalid payloads are clean errors and never create a session row.
    for (payload, expected) in [
        ("{not json".to_owned(), "not valid JSON"),
        ("{\"session\":{},\"messages\":{}}".to_owned(), "not a valid TruongCode session export"),
        (
            "{\"session\":{\"title\":\"x\"},\"messages\":[{\"role\":\"user\",\"parts\":[{\"type\":\"text\",\"text\":\"x\"},{\"type\":\"image\",\"media_type\":\"image/png\",\"data\":\"bad!!\",\"name\":\"x.png\"}]}]}".to_owned(),
            "invalid image attachment",
        ),
    ] {
        let error = runtime
            .import_session_json(&payload)
            .await
            .expect_err("invalid payload rejected");
        assert!(error.contains(expected), "{error}");
    }
    let empty_sessions = runtime
        .list_sessions()
        .await
        .expect("list sessions after invalid imports");
    assert!(
        empty_sessions.is_empty(),
        "invalid imports leave no session rows"
    );

    // Start a turn (which creates a session on demand): import is refused
    // without cancelling the running turn or creating anything.
    let accepted = runtime
        .send_prompt("slow turn")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    let busy = runtime
        .import_session_json(&valid)
        .await
        .expect_err("import while busy");
    assert_eq!(busy, "Turn is running. Stop it first, then import.");
    assert!(runtime.bootstrap().await.expect("bootstrap").busy);
    assert_eq!(
        runtime
            .list_sessions()
            .await
            .expect("list sessions while busy")
            .len(),
        1,
        "busy import created nothing"
    );
    assert!(runtime.cancel_turn().await.expect("cancel slow turn"));
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // After the turn ends the same payload imports; the file path path is
    // validated and reads the real file, while the source file stays untouched.
    let lab = TempDir::new().expect("temp import lab");
    let file = lab.path().join("session.json");
    std::fs::write(&file, &valid).expect("write import file");
    let before = std::fs::read(&file).expect("read import file");
    let snapshot = runtime
        .import_session_file(file.to_str().expect("utf-8 path"))
        .await
        .expect("import from file");
    assert_eq!(
        snapshot.session.as_ref().map(|s| s.title.as_str()),
        Some("Valid import")
    );
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(
        runtime.list_sessions().await.expect("list sessions").len(),
        2
    );
    assert_eq!(std::fs::read(&file).expect("source still readable"), before);

    // Path validation failures are clean and create nothing.
    let relative = runtime
        .import_session_file("relative/session.json")
        .await
        .expect_err("relative import path");
    assert!(relative.contains("absolute path"), "{relative}");
    let wrong_ext = lab.path().join("session.txt");
    std::fs::write(&wrong_ext, &valid).expect("write wrong extension");
    let ext_error = runtime
        .import_session_file(wrong_ext.to_str().expect("utf-8 path"))
        .await
        .expect_err("wrong extension");
    assert!(ext_error.contains(".json"), "{ext_error}");
    let missing = lab.path().join("missing.json");
    let missing_error = runtime
        .import_session_file(missing.to_str().expect("utf-8 path"))
        .await
        .expect_err("missing import file");
    assert!(
        missing_error.contains("Could not read the session file"),
        "{missing_error}"
    );
    assert_eq!(
        runtime.list_sessions().await.expect("final sessions").len(),
        2
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_prompt_is_refused_while_a_turn_is_running() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow reply"),
        Duration::from_millis(400),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let accepted = runtime.send_prompt("first").await.expect("first prompt");
    let refused = runtime
        .send_prompt("second")
        .await
        .expect_err("concurrent prompt must be refused");
    assert!(
        refused.contains("a turn is already running"),
        "clear busy error: {refused}"
    );
    // Empty prompts are also rejected cleanly (after the busy check).
    let finished = wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let empty = runtime
        .send_prompt("   \n\t ")
        .await
        .expect_err("empty prompt must be refused");
    assert!(empty.contains("prompt cannot be empty"), "{empty}");
    // Only one user message was persisted for the refused second prompt.
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    let user_messages = snapshot
        .messages
        .iter()
        .filter(|message| message.role == opencode_core::message::Role::User)
        .count();
    assert_eq!(user_messages, 1);

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Permissions
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_prompt_can_be_answered_through_reply_permission() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("note.txt", "after\n")),
        ScriptedTurn::new(text_turn("Done editing.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let accepted = runtime
        .send_prompt("please write note.txt")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;

    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("permission_requested event forwarded");
    let request = match requested {
        AgentEvent::PermissionRequested { request } => request,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(request.session_id, session_id);
    assert_eq!(request.action, PermissionAction::Edit);
    assert!(
        request.target.ends_with("note.txt"),
        "target: {}",
        request.target
    );
    assert!(
        !fixture.workspace.join("note.txt").exists(),
        "the write tool must not run before the permission answer"
    );

    let delivered = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply accepted");
    assert!(delivered, "decision was delivered to the waiting request");

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 2, "tool step + final answer step");
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(fixture.read_workspace_file("note.txt"), "after\n");

    let events = sink.events();
    let requested_index = event_index(&events, |event| {
        matches!(event, AgentEvent::PermissionRequested { .. })
    })
    .expect("permission_requested recorded");
    let resolved_index = event_index(&events, |event| {
        matches!(
            event,
            AgentEvent::PermissionResolved {
                decision: PermissionDecision::Allow,
                ..
            }
        )
    })
    .expect("permission_resolved recorded");
    let completed_index = event_index(&events, |event| {
        matches!(
            event,
            AgentEvent::ToolCallCompleted { name, is_error, .. } if name == "write" && !is_error
        )
    })
    .expect("tool_call_completed for write recorded");
    assert!(requested_index < resolved_index);
    assert!(resolved_index < completed_index);
    let tool_started = event_index(&events, |event| {
        matches!(
            event,
            AgentEvent::ToolCallStarted { name, .. } if name == "write"
        )
    })
    .expect("tool_call_started for write recorded");
    // The runner announces every tool call up front, then the tool asks for
    // permission before mutating anything.
    assert!(tool_started < requested_index);

    // Duplicate answers and unknown ids are reported as `false`; malformed ids
    // produce a clean error rather than a panic.
    let duplicate = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
        .await
        .expect("duplicate reply is not an error");
    assert!(
        !duplicate,
        "an already resolved request cannot be answered again"
    );
    let unknown = runtime
        .reply_permission(&Uuid::new_v4().to_string(), PermissionDecision::Allow)
        .await
        .expect("unknown id is not a protocol error");
    assert!(!unknown);
    let malformed = runtime
        .reply_permission("not-a-uuid", PermissionDecision::Allow)
        .await
        .expect_err("malformed id is a clean JS error");
    assert!(
        malformed.contains("invalid permission request id"),
        "{malformed}"
    );

    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!snapshot.busy);
    assert_eq!(snapshot.session.as_ref().map(|s| s.id), Some(session_id));
    let assistant_text: String = snapshot
        .messages
        .iter()
        .filter(|message| message.role == opencode_core::message::Role::Assistant)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            opencode_core::message::MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(assistant_text, "Done editing.");
    let tool_calls = snapshot
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter(|part| matches!(part, opencode_core::message::MessagePart::ToolCall { .. }))
        .count();
    assert_eq!(tool_calls, 1);

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Cancellation
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_turn_interrupts_the_active_turn_and_the_next_prompt_still_runs() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("never delivered"), Duration::from_secs(2)),
        ScriptedTurn::new(text_turn("after cancel")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    // Create the session up front so undo can be exercised while busy.
    let session = runtime.new_session().await.expect("new session");
    let accepted = runtime
        .send_prompt("cancel me")
        .await
        .expect("prompt accepted");
    assert_eq!(accepted.session_id, session.session.id);
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    // Undo is refused while the turn is running.
    let undo_error = runtime
        .undo_snapshot(None)
        .await
        .expect_err("undo while busy is refused");
    assert!(
        undo_error.contains("cannot undo while a turn is running"),
        "{undo_error}"
    );

    let signalled = runtime.cancel_turn().await.expect("cancel accepted");
    assert!(signalled, "an active turn was signalled");

    let finished = wait_for_turn_finished(&sink, session.session.id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(reason, TurnStopReason::Cancelled);
            assert!(steps <= 1, "cancellation happened before completion");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    let second_cancel = runtime.cancel_turn().await.expect("idle cancel accepted");
    assert!(!second_cancel, "no turn was running anymore");

    // The cancelled runner has a spent token; the next prompt rebuilds it.
    runtime
        .send_prompt("try again")
        .await
        .expect("follow-up prompt accepted");
    let completed = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::TurnFinished {
                    reason: TurnStopReason::Completed,
                    ..
                }
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("follow-up turn completed");
    assert!(matches!(completed, AgentEvent::TurnFinished { .. }));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let snapshot = runtime.bootstrap().await.expect("bootstrap after cancel");
    let assistant_text: String = snapshot
        .messages
        .iter()
        .filter(|message| message.role == opencode_core::message::Role::Assistant)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            opencode_core::message::MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(assistant_text, "after cancel");
    // First (cancelled) turn + follow-up turn + one detached title request.
    wait_for_requests(&provider, 3, EVENT_TIMEOUT).await;
    assert_eq!(provider.request_count(), 3);

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Modes, sessions, models and workspace switching
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switch_mode_persists_through_the_runner_and_applies_to_new_sessions() {
    let fixture = WorkspaceFixture::new("http://127.0.0.1:9");
    let (runtime, _sink) = start_runtime(&fixture).await;

    // Before any session exists the mode is stored for the next session.
    assert_eq!(
        runtime
            .switch_mode(AgentMode::Plan)
            .await
            .expect("switch mode"),
        AgentMode::Plan
    );
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(snapshot.mode, AgentMode::Plan);
    assert!(snapshot.session.is_none());

    let created = runtime.new_session().await.expect("new session");
    assert_eq!(created.session.mode, AgentMode::Plan);
    assert_eq!(created.mode, AgentMode::Plan);
    assert_eq!(created.model_id, TEST_MODEL);
    assert!(created.messages.is_empty());
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(
        snapshot.session.as_ref().map(|s| s.mode),
        Some(AgentMode::Plan)
    );

    // With an active runner, `set_mode` persists through the SQLite store.
    assert_eq!(
        runtime
            .switch_mode(AgentMode::Build)
            .await
            .expect("switch back to build"),
        AgentMode::Build
    );
    let sessions = runtime.list_sessions().await.expect("list sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].mode, AgentMode::Build);
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(snapshot.mode, AgentMode::Build);
    assert_eq!(
        snapshot.session.as_ref().map(|s| s.mode),
        Some(AgentMode::Build)
    );

    let next = runtime.new_session().await.expect("second session");
    assert_eq!(next.mode, AgentMode::Build);
    assert_eq!(
        runtime.list_sessions().await.expect("list sessions").len(),
        2
    );

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_model_rebuilds_the_runtime_and_keeps_the_session_on_failure() {
    let fixture = WorkspaceFixture::new("http://127.0.0.1:9");
    let (runtime, _sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.expect("new session");
    assert_eq!(session.model_id, TEST_MODEL);
    assert_eq!(
        runtime
            .list_models()
            .await
            .expect("list models")
            .into_iter()
            .map(|model| model.id)
            .collect::<Vec<_>>(),
        vec![TEST_MODEL.to_owned(), CHEAP_MODEL.to_owned()]
    );

    let switched = runtime
        .set_model(CHEAP_MODEL)
        .await
        .expect("switch to cheap model");
    assert_eq!(switched.model_id, CHEAP_MODEL);
    assert_eq!(
        switched.session.as_ref().map(|s| s.model_id.as_str()),
        Some(CHEAP_MODEL)
    );
    assert_eq!(switched.sessions[0].model_id, CHEAP_MODEL);
    assert_eq!(
        switched.session.as_ref().map(|s| s.id),
        Some(session.session.id)
    );
    assert_eq!(
        read_global_config(&fixture.paths.global_config)
            .expect("read global config")
            .get("default_model")
            .and_then(toml::Value::as_str),
        Some(CHEAP_MODEL),
        "the picked model is remembered as the default for future sessions"
    );

    // Re-selecting the current model is a no-op.
    let same = runtime
        .set_model(CHEAP_MODEL)
        .await
        .expect("same model is a no-op");
    assert_eq!(same.model_id, CHEAP_MODEL);

    // An unknown model fails cleanly and leaves the runtime + session intact.
    let error = runtime
        .set_model("missing-model")
        .await
        .expect_err("unknown model must fail");
    assert!(
        error.contains("failed to switch to model `missing-model`"),
        "{error}"
    );
    assert!(error.contains("unknown model `missing-model`"), "{error}");
    let after_failure = runtime
        .bootstrap()
        .await
        .expect("bootstrap after failed switch");
    assert_eq!(after_failure.model_id, CHEAP_MODEL);
    assert_eq!(
        after_failure.session.as_ref().map(|s| s.id),
        Some(session.session.id)
    );
    assert_eq!(
        after_failure.session.as_ref().map(|s| s.model_id.as_str()),
        Some(CHEAP_MODEL)
    );

    let empty_error = runtime
        .set_model("  ")
        .await
        .expect_err("empty model id must fail");
    assert!(
        empty_error.contains("model id cannot be empty"),
        "{empty_error}"
    );

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_session_restores_messages_and_open_workspace_switches_projects() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("First reply")),
        ScriptedTurn::new(text_turn("Second reply")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let first = runtime.new_session().await.expect("first session");
    runtime
        .send_prompt("first prompt")
        .await
        .expect("first prompt accepted");
    wait_for_turn_finished(&sink, first.session.id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let second = runtime.new_session().await.expect("second session");
    runtime
        .send_prompt("second prompt")
        .await
        .expect("second prompt accepted");
    wait_for_turn_finished(&sink, second.session.id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let sessions = runtime.list_sessions().await.expect("list sessions");
    assert_eq!(sessions.len(), 2);
    let ids: Vec<Uuid> = sessions.iter().map(|session| session.id).collect();
    assert!(ids.contains(&first.session.id));
    assert!(ids.contains(&second.session.id));

    // Load the older session: transcript and effective state are restored.
    let loaded = runtime
        .load_session(&first.session.id.to_string())
        .await
        .expect("load first session");
    assert_eq!(loaded.session.id, first.session.id);
    assert_eq!(loaded.mode, AgentMode::Build);
    assert_eq!(loaded.model_id, TEST_MODEL);
    let texts: Vec<String> = loaded
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            opencode_core::message::MessagePart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        vec!["first prompt".to_owned(), "First reply".to_owned()]
    );
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(
        snapshot.session.as_ref().map(|s| s.id),
        Some(first.session.id)
    );
    assert_eq!(snapshot.messages.len(), loaded.messages.len());

    // Clean errors for malformed / unknown session ids.
    let malformed = runtime
        .load_session("not-a-uuid")
        .await
        .expect_err("malformed session id");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    let unknown = runtime
        .load_session(&Uuid::new_v4().to_string())
        .await
        .expect_err("unknown session id");
    assert!(unknown.contains("was not found"), "{unknown}");

    // Open a second project directory: workspace state resets, sessions are
    // scoped to the active workspace, and old sessions cannot be loaded.
    let second_workspace = fixture.add_workspace("workspace-two");
    let switched = runtime
        .open_workspace(&second_workspace.to_string_lossy())
        .await
        .expect("open second workspace");
    assert!(
        switched.workspace_path.ends_with("/workspace-two"),
        "workspace_path: {}",
        switched.workspace_path
    );
    assert!(switched.sessions.is_empty());
    assert!(switched.session.is_none());
    assert!(switched.messages.is_empty());
    assert_eq!(switched.model_id, TEST_MODEL);
    assert_eq!(switched.mode, AgentMode::Build);
    assert!(runtime
        .list_sessions()
        .await
        .expect("list sessions")
        .is_empty());
    // T70: `load_session` may switch the display to a session in another
    // workspace (builds the display runtime for it) without any transition or
    // cancellation; `open_workspace` remains the explicit project switch.
    let cross_workspace = runtime
        .load_session(&first.session.id.to_string())
        .await
        .expect("load_session switches to another workspace's session");
    assert_eq!(cross_workspace.session.id, first.session.id);
    assert_eq!(cross_workspace.running_session_id, None);
    let cross_snapshot = runtime
        .bootstrap()
        .await
        .expect("bootstrap cross-workspace display");
    assert!(
        cross_snapshot.workspace_path.ends_with("/workspace"),
        "display switched to the session's workspace: {}",
        cross_snapshot.workspace_path
    );
    assert!(
        !cross_workspace.messages.is_empty(),
        "the cross-workspace session's transcript is loaded"
    );
    let back_to_second = runtime
        .open_workspace(&second_workspace.to_string_lossy())
        .await
        .expect("return to the second workspace");
    assert!(
        back_to_second.workspace_path.ends_with("/workspace-two")
            && back_to_second.session.is_none()
            && back_to_second.messages.is_empty()
    );

    // Invalid paths fail cleanly and keep the previous workspace active.
    let empty = runtime
        .open_workspace("  ")
        .await
        .expect_err("empty workspace path");
    assert!(empty.contains("workspace path cannot be empty"), "{empty}");
    let missing = fixture
        .workspace
        .parent()
        .expect("root")
        .join("not-a-workspace");
    let invalid = runtime
        .open_workspace(&missing.to_string_lossy())
        .await
        .expect_err("missing workspace directory");
    assert!(invalid.contains("cannot open workspace"), "{invalid}");
    let still_second = runtime.bootstrap().await.expect("bootstrap after failure");
    assert!(still_second.workspace_path.ends_with("/workspace-two"));

    // Opening the original workspace again restores its session list.
    let back = runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("open original workspace");
    assert!(back.workspace_path.ends_with("/workspace"));
    assert_eq!(back.sessions.len(), 2);

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Project switcher (`list_projects`)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_projects_groups_sessions_with_counts_order_current_and_stale_exclusion() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    // Workspace A is the startup workspace: two top-level sessions.
    let a_first = runtime.new_session().await.expect("first session in A");
    tokio::time::sleep(Duration::from_millis(15)).await;
    runtime.new_session().await.expect("second session in A");
    let a_snapshot = runtime.bootstrap().await.expect("bootstrap workspace A");
    let a_path = a_snapshot.workspace_path.clone();

    // Workspace B gets one top-level session, then C gets one after it.
    let workspace_b = fixture.add_workspace("workspace-b");
    let b_snapshot = runtime
        .open_workspace(&workspace_b.to_string_lossy())
        .await
        .expect("open workspace B");
    let b_key = b_snapshot.workspace_path.clone();
    runtime.new_session().await.expect("session in B");
    tokio::time::sleep(Duration::from_millis(15)).await;

    let workspace_c = fixture.add_workspace("workspace-c");
    let c_snapshot = runtime
        .open_workspace(&workspace_c.to_string_lossy())
        .await
        .expect("open workspace C");
    let c_key = c_snapshot.workspace_path.clone();
    runtime.new_session().await.expect("session in C");
    tokio::time::sleep(Duration::from_millis(15)).await;

    // Back to A: a third top-level session makes A the most recently used
    // non-current workspace.
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("re-open workspace A");
    runtime.new_session().await.expect("third session in A");

    // Open the shared SQLite database directly to seed history that the
    // runtime itself cannot create: a subagent child session and sessions for
    // workspaces that were never opened in this test.
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository = opencode_storage::repository::SqliteRepository::open(&db_path)
        .expect("open shared repository");

    // A child session in A bumps A's recency but is not a top-level session.
    tokio::time::sleep(Duration::from_millis(15)).await;
    let child = repository
        .create_session(
            &opencode_storage::repository::NewSession::new(a_path.as_str(), TEST_MODEL)
                .with_parent_id(a_first.session.id),
        )
        .expect("child session in A");

    // Workspace D exists on disk and only surfaces through session history.
    let workspace_d = fixture.add_workspace("workspace-d");
    let d_key = opencode_core::normalize_path(
        &opencode_tui::runtime::canonicalize_workspace(&workspace_d)
            .expect("canonicalize workspace D"),
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
    let d_session = repository
        .create_session(&opencode_storage::repository::NewSession::new(
            d_key.as_str(),
            TEST_MODEL,
        ))
        .expect("session in D");

    // Stale workspace: a session was recorded but the directory is gone.
    let workspace_stale = fixture.add_workspace("workspace-stale");
    let stale_key = opencode_core::normalize_path(
        &opencode_tui::runtime::canonicalize_workspace(&workspace_stale)
            .expect("canonicalize stale workspace"),
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
    repository
        .create_session(&opencode_storage::repository::NewSession::new(
            stale_key.as_str(),
            TEST_MODEL,
        ))
        .expect("session in stale workspace");
    std::fs::remove_dir_all(&workspace_stale).expect("remove stale workspace");
    drop(repository);

    // E is an existing empty workspace opened as the current project: it must
    // appear even with zero sessions and is pinned first.
    let workspace_e = fixture.add_workspace("workspace-e");
    let e_snapshot = runtime
        .open_workspace(&workspace_e.to_string_lossy())
        .await
        .expect("open workspace E");
    assert!(e_snapshot.sessions.is_empty());
    let e_key = e_snapshot.workspace_path.clone();

    let projects = runtime.list_projects().await.expect("list projects");
    let summary: Vec<(&str, u32)> = projects
        .iter()
        .map(|project| (project.path.as_str(), project.session_count))
        .collect();
    assert_eq!(
        summary,
        vec![
            (e_key.as_str(), 0),
            (d_key.as_str(), 1),
            (a_path.as_str(), 3),
            (c_key.as_str(), 1),
            (b_key.as_str(), 1),
        ],
        "current first, then newest used; stale hidden; child sessions excluded from counts"
    );
    let names: Vec<&str> = projects
        .iter()
        .map(|project| project.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "workspace-e",
            "workspace-d",
            "workspace",
            "workspace-c",
            "workspace-b",
        ]
    );
    assert!(
        projects.iter().all(|project| project.path != stale_key),
        "stale workspace path must be excluded: {projects:?}"
    );
    // `updated_at` follows the newest session in the workspace, including the
    // child session in A; D is newer than A's child, so D sorts before A.
    assert_eq!(projects[1].updated_at, d_session.updated_at);
    assert_eq!(projects[2].updated_at, child.updated_at);
    assert!(projects[2].updated_at > projects[3].updated_at);
    assert!(projects[3].updated_at > projects[4].updated_at);

    // The current workspace stays listed even if its directory disappears.
    std::fs::remove_dir_all(&workspace_e).expect("remove current workspace directory");
    let after = runtime
        .list_projects()
        .await
        .expect("list projects after removing current directory");
    assert_eq!(after[0].path, e_key);
    assert_eq!(after[0].session_count, 0);
    assert!(
        after.iter().all(|project| project.path != stale_key),
        "stale workspace path must stay excluded: {after:?}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Home overview + cross-workspace session opening (T5.1)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_overview_lists_projects_and_recent_top_level_sessions_across_workspaces() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    // Workspace A (startup): two top-level sessions.
    let a_first = runtime.new_session().await.expect("A1");
    tokio::time::sleep(Duration::from_millis(15)).await;
    let a_second = runtime.new_session().await.expect("A2");
    let a_key = runtime
        .bootstrap()
        .await
        .expect("bootstrap A")
        .workspace_path;

    // A subagent child in A (newer than A2, must never appear in the overview).
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    tokio::time::sleep(Duration::from_millis(15)).await;
    repository
        .create_session(
            &opencode_storage::repository::NewSession::new(a_key.as_str(), TEST_MODEL)
                .with_parent_id(a_first.session.id),
        )
        .expect("child in A");

    // Workspace B gets one top-level session; it is the active project.
    let workspace_b = fixture.add_workspace("workspace-b");
    let b_key = runtime
        .open_workspace(&workspace_b.to_string_lossy())
        .await
        .expect("open B")
        .workspace_path;
    tokio::time::sleep(Duration::from_millis(15)).await;
    let b_first = runtime.new_session().await.expect("B1");

    // Stale workspace: a session exists, the directory is gone → excluded.
    let workspace_stale = fixture.add_workspace("workspace-stale");
    let stale_key = opencode_core::normalize_path(
        &opencode_tui::runtime::canonicalize_workspace(&workspace_stale)
            .expect("canonicalize stale"),
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
    repository
        .create_session(&opencode_storage::repository::NewSession::new(
            stale_key.as_str(),
            TEST_MODEL,
        ))
        .expect("stale session");
    std::fs::remove_dir_all(&workspace_stale).expect("remove stale dir");

    // Workspace C exists on disk and only surfaces through session history.
    let workspace_c = fixture.add_workspace("workspace-c");
    let c_key = opencode_core::normalize_path(
        &opencode_tui::runtime::canonicalize_workspace(&workspace_c).expect("canonicalize C"),
    );
    tokio::time::sleep(Duration::from_millis(15)).await;
    let c_session = repository
        .create_session(
            &opencode_storage::repository::NewSession::new(c_key.as_str(), TEST_MODEL)
                .with_title("History-only thread"),
        )
        .expect("session in C");
    drop(repository);

    let overview = runtime.home_overview().await.expect("home overview");
    assert_eq!(overview.workspace_path, b_key);
    // Projects: current B pinned first, then newest-used C, then A; stale omitted.
    let project_paths: Vec<&str> = overview
        .projects
        .iter()
        .map(|project| project.path.as_str())
        .collect();
    assert_eq!(
        project_paths,
        vec![b_key.as_str(), c_key.as_str(), a_key.as_str()],
        "current first, then newest used; stale excluded"
    );
    let counts: Vec<u32> = overview
        .projects
        .iter()
        .map(|project| project.session_count)
        .collect();
    assert_eq!(
        counts,
        vec![1, 1, 2],
        "top-level counts (A's child excluded)"
    );
    // Sessions: top-level only, across all listed projects, newest first.
    let session_ids: Vec<Uuid> = overview.sessions.iter().map(|s| s.id).collect();
    assert_eq!(
        session_ids,
        vec![
            c_session.id,
            b_first.session.id,
            a_second.session.id,
            a_first.session.id
        ],
        "newest first across workspaces; child + stale sessions excluded"
    );
    assert!(overview.sessions.iter().all(|s| s.parent_id.is_none()));
    assert!(overview
        .sessions
        .iter()
        .all(|s| s.workspace_path != stale_key));
    assert_eq!(overview.sessions[0].title, "History-only thread");
    assert_eq!(overview.sessions[0].workspace_path, c_key);
    assert_eq!(overview.sessions[1].workspace_path, b_key);
    assert_eq!(overview.sessions[2].workspace_path, a_key);
    assert_eq!(overview.sessions[2].model_id, TEST_MODEL);
    assert_eq!(overview.sessions[2].mode, AgentMode::Build);
    assert!(overview
        .sessions
        .windows(2)
        .all(|pair| pair[0].updated_at >= pair[1].updated_at));

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_overview_caps_recent_sessions_at_the_host_limit_newest_first() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let key = runtime.bootstrap().await.expect("bootstrap").workspace_path;
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    let mut ids = Vec::new();
    let total = crate::app::HOME_SESSION_LIMIT + 5;
    for index in 0..total {
        let created = repository
            .create_session(
                &opencode_storage::repository::NewSession::new(key.as_str(), TEST_MODEL)
                    .with_title(format!("Thread {index}")),
            )
            .expect("create session");
        // Sleep past the millisecond tick, then bump updated_at so every row's
        // timestamp is strictly newer than the previous row's.
        tokio::time::sleep(Duration::from_millis(2)).await;
        repository
            .update_session_title(created.id, format!("Thread {index}"))
            .expect("bump updated_at");
        ids.push(created.id);
    }
    drop(repository);

    let overview = runtime.home_overview().await.expect("home overview");
    assert_eq!(overview.sessions.len(), crate::app::HOME_SESSION_LIMIT);
    let expected: Vec<Uuid> = ids
        .iter()
        .rev()
        .take(crate::app::HOME_SESSION_LIMIT)
        .copied()
        .collect();
    assert_eq!(
        overview.sessions.iter().map(|s| s.id).collect::<Vec<_>>(),
        expected,
        "newest 200 sessions, newest first"
    );
    assert!(overview
        .sessions
        .windows(2)
        .all(|pair| pair[0].updated_at >= pair[1].updated_at));

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_session_anywhere_switches_projects_and_opens_the_session() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    // A: two sessions (the first becomes the cross-workspace target).
    let a_first = runtime.new_session().await.expect("A1");
    runtime.new_session().await.expect("A2");
    let a_key = runtime
        .bootstrap()
        .await
        .expect("bootstrap A")
        .workspace_path;

    // B: one session; B is made current.
    let workspace_b = fixture.add_workspace("workspace-b");
    let b_key = runtime
        .open_workspace(&workspace_b.to_string_lossy())
        .await
        .expect("open B")
        .workspace_path;
    let b_first = runtime.new_session().await.expect("B1");

    // From B, open A's first session: the runtime switches project + activates it.
    let opened = runtime
        .open_session_anywhere(&a_first.session.id.to_string())
        .await
        .expect("open A session from B");
    assert_eq!(opened.workspace_path, a_key);
    assert_eq!(
        opened.session.as_ref().map(|session| session.id),
        Some(a_first.session.id)
    );
    assert_eq!(opened.sessions.len(), 2);
    assert!(opened.messages.is_empty());
    assert_eq!(opened.model_id, TEST_MODEL);
    assert_eq!(opened.mode, AgentMode::Build);
    assert_eq!(
        runtime.list_sessions().await.expect("list sessions").len(),
        2,
        "the workspace really switched to A"
    );

    // Cross back to B's session.
    let back = runtime
        .open_session_anywhere(&b_first.session.id.to_string())
        .await
        .expect("open B session from A");
    assert_eq!(back.workspace_path, b_key);
    assert_eq!(
        back.session.as_ref().map(|session| session.id),
        Some(b_first.session.id)
    );
    assert_eq!(back.sessions.len(), 1);

    // A session already in the current workspace works as well.
    let same = runtime
        .open_session_anywhere(&b_first.session.id.to_string())
        .await
        .expect("same-workspace open");
    assert_eq!(same.workspace_path, b_key);
    assert_eq!(
        same.session.as_ref().map(|session| session.id),
        Some(b_first.session.id)
    );

    // Unknown / malformed ids are clean errors and leave B active.
    let unknown = runtime
        .open_session_anywhere(&Uuid::new_v4().to_string())
        .await
        .expect_err("unknown session id");
    assert!(unknown.contains("was not found"), "{unknown}");
    let malformed = runtime
        .open_session_anywhere("not-a-uuid")
        .await
        .expect_err("malformed session id");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    assert_eq!(
        runtime.bootstrap().await.expect("still B").workspace_path,
        b_key
    );

    // A session whose workspace directory vanished fails cleanly and keeps B active.
    let stale_dir = fixture.add_workspace("workspace-stale");
    let stale_key = opencode_core::normalize_path(
        &opencode_tui::runtime::canonicalize_workspace(&stale_dir).expect("canonicalize stale"),
    );
    let repository = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .expect("open repo");
    let stale_session = repository
        .create_session(&opencode_storage::repository::NewSession::new(
            stale_key.as_str(),
            TEST_MODEL,
        ))
        .expect("stale session");
    drop(repository);
    std::fs::remove_dir_all(&stale_dir).expect("remove stale dir");
    let stale = runtime
        .open_session_anywhere(&stale_session.id.to_string())
        .await
        .expect_err("stale workspace session");
    assert!(stale.contains("directory no longer exists"), "{stale}");
    assert_eq!(
        runtime
            .bootstrap()
            .await
            .expect("still B after stale")
            .workspace_path,
        b_key
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Rename + export session (T5.2)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_session_trims_validates_and_returns_a_refreshed_snapshot() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    // No active session → clean error, nothing changes.
    let none = runtime
        .rename_session("Nope")
        .await
        .expect_err("rename with no active session");
    assert!(
        none.contains("Start a conversation before renaming."),
        "{none}"
    );

    let created = runtime.new_session().await.expect("new session");
    let id = created.session.id;
    let before = runtime.bootstrap().await.expect("bootstrap before");
    runtime
        .switch_mode(AgentMode::Plan)
        .await
        .expect("switch to plan");
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    repository
        .append_message(&opencode_core::message::Message {
            id: Uuid::new_v4(),
            session_id: id,
            role: opencode_core::message::Role::User,
            parts: vec![opencode_core::message::MessagePart::Text {
                text: "Keep these words".to_owned(),
            }],
            created_at: 1_700_000_000_000,
        })
        .expect("append message");
    drop(repository);

    // Validation: trimmed empty and over-long titles are rejected untouched.
    assert_eq!(
        runtime
            .rename_session("   \t  ")
            .await
            .expect_err("empty title"),
        "Session title cannot be empty."
    );
    let too_long = "x".repeat(crate::app::SESSION_TITLE_MAX_CHARS + 1);
    assert_eq!(
        runtime
            .rename_session(&too_long)
            .await
            .expect_err("long title"),
        format!(
            "Session title must be {} characters or fewer.",
            crate::app::SESSION_TITLE_MAX_CHARS
        )
    );
    let unchanged = runtime
        .bootstrap()
        .await
        .expect("bootstrap after rejections");
    assert_eq!(
        unchanged.session.as_ref().map(|s| s.title.as_str()),
        Some("")
    );

    // Exactly the max count (multi-byte chars count as one) is accepted and trimmed.
    let max_title = "é".repeat(crate::app::SESSION_TITLE_MAX_CHARS);
    let snapshot = runtime
        .rename_session(&format!("  {max_title}  "))
        .await
        .expect("max title accepted");
    assert_eq!(
        snapshot.session.as_ref().map(|s| s.title.as_str()),
        Some(max_title.as_str())
    );
    assert_eq!(
        snapshot.sessions[0].title, max_title,
        "session list reflects the rename"
    );
    assert_eq!(snapshot.workspace_path, before.workspace_path);
    assert_eq!(snapshot.model_id, before.model_id, "model preserved");
    assert_eq!(snapshot.mode, AgentMode::Plan, "mode preserved");
    assert_eq!(snapshot.messages.len(), 1, "messages preserved");
    match &snapshot.messages[0].parts[0] {
        opencode_core::message::MessagePart::Text { text } => {
            assert_eq!(text, "Keep these words")
        }
        other => panic!("unexpected part: {other:?}"),
    }

    // Normal rename: trimmed, persisted, bumps updated_at, reflected everywhere.
    let updated = runtime
        .rename_session("  Fix the title  ")
        .await
        .expect("rename");
    assert_eq!(
        updated.session.as_ref().map(|s| s.title.as_str()),
        Some("Fix the title")
    );
    assert_eq!(updated.sessions[0].title, "Fix the title");
    assert!(
        updated.session.as_ref().map(|s| s.updated_at).unwrap_or(0)
            >= before.session.as_ref().map(|s| s.updated_at).unwrap_or(0),
        "updated_at is bumped through the repository title machinery"
    );
    assert_eq!(updated.mode, AgentMode::Plan);
    assert_eq!(updated.messages.len(), 1);
    let persisted = opencode_storage::repository::SqliteRepository::open(&db_path)
        .expect("reopen repo")
        .get_session(id)
        .expect("get session")
        .expect("session exists");
    assert_eq!(persisted.title, "Fix the title");
    assert_eq!(
        runtime.list_sessions().await.expect("list sessions")[0].title,
        "Fix the title"
    );
    assert_eq!(
        runtime
            .bootstrap()
            .await
            .expect("bootstrap after rename")
            .session
            .as_ref()
            .map(|s| s.title.as_str()),
        Some("Fix the title")
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_session_json_is_pretty_deterministic_and_round_trips_messages() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    let none = runtime
        .export_session_json(None)
        .await
        .expect_err("export with no active session");
    assert!(
        none.contains("Start a conversation before exporting."),
        "{none}"
    );

    let created = runtime.new_session().await.expect("new session");
    let id = created.session.id;
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    let workspace_path = snapshot.workspace_path.clone();
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    repository
        .append_message(&opencode_core::message::Message {
            id: Uuid::new_v4(),
            session_id: id,
            role: opencode_core::message::Role::User,
            parts: vec![opencode_core::message::MessagePart::Text {
                text: "Hello export".to_owned(),
            }],
            created_at: 1_700_000_000_000,
        })
        .expect("append user message");
    repository
        .append_message(&opencode_core::message::Message {
            id: Uuid::new_v4(),
            session_id: id,
            role: opencode_core::message::Role::Assistant,
            parts: vec![
                opencode_core::message::MessagePart::Text {
                    text: "Hi there — exported.".to_owned(),
                },
                opencode_core::message::MessagePart::ToolCall {
                    call_id: "call-1".to_owned(),
                    name: "read".to_owned(),
                    arguments: serde_json::json!({"path": "README.md"}),
                },
            ],
            created_at: 1_700_000_001_000,
        })
        .expect("append assistant message");
    drop(repository);

    let first = runtime.export_session_json(None).await.expect("export #1");
    let second = runtime.export_session_json(None).await.expect("export #2");
    assert_eq!(first, second, "export is deterministic (no exported_at)");
    assert!(
        first.contains("\n  \"session\": {"),
        "pretty printed: {first}"
    );
    assert!(
        first.contains("\n  \"messages\": ["),
        "pretty printed: {first}"
    );

    let value: serde_json::Value = serde_json::from_str(&first).expect("valid JSON export");
    let object = value.as_object().expect("export object");
    assert_eq!(object.len(), 3, "session + workspace_path + messages only");
    assert_eq!(value["session"]["id"], id.to_string());
    assert_eq!(value["session"]["title"], "");
    assert_eq!(value["session"]["mode"], "build");
    assert_eq!(value["workspace_path"], workspace_path);
    let messages = value["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[0]["session_id"], id.to_string());
    assert_eq!(messages[0]["parts"][0]["type"], "text");
    assert_eq!(messages[0]["parts"][0]["text"], "Hello export");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(messages[1]["parts"][0]["text"], "Hi there — exported.");
    assert_eq!(messages[1]["parts"][1]["type"], "tool_call");
    assert_eq!(messages[1]["parts"][1]["name"], "read");
    assert_eq!(messages[1]["parts"][1]["call_id"], "call-1");

    // Renaming updates the exported metadata; messages/model/mode stay intact.
    runtime
        .rename_session("Exported thread")
        .await
        .expect("rename before export");
    let after = runtime
        .export_session_json(None)
        .await
        .expect("export after rename");
    let after_value: serde_json::Value = serde_json::from_str(&after).expect("valid JSON");
    assert_eq!(after_value["session"]["title"], "Exported thread");
    assert_eq!(after_value["session"]["mode"], "build");
    assert_eq!(after_value["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(after_value["workspace_path"], workspace_path);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn tool_result_images_round_trip_through_session_export_and_import() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    let created = runtime.new_session().await.expect("new session");
    let source_id = created.session.id;
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(snapshot.session.as_ref().map(|s| s.id), Some(source_id));
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    repository
        .append_message(&Message::new(
            source_id,
            Role::Assistant,
            vec![MessagePart::tool_call(
                "call-shot",
                "browser_screenshot",
                serde_json::json!({}),
            )],
            1_700_000_000_000,
        ))
        .expect("append assistant");
    repository
        .append_message(&Message::new(
            source_id,
            Role::Tool,
            vec![MessagePart::tool_result_with_images(
                "call-shot",
                "browser_screenshot",
                "Screenshot of Fixture — 800×600, attached as tool-result image.",
                false,
                false,
                vec![ToolResultImage::new(
                    "image/png",
                    png,
                    Some("browser-screenshot.png".to_owned()),
                )],
            )],
            1_700_000_001_000,
        ))
        .expect("append tool");
    drop(repository);

    // Export carries the tool-result image in the existing `parts` JSON (T58
    // export format is unchanged apart from the additive `images` field).
    let exported = runtime.export_session_json(None).await.expect("export");
    let value: serde_json::Value = serde_json::from_str(&exported).expect("export json");
    let tool_part = &value["messages"][1]["parts"][0];
    assert_eq!(tool_part["type"], "tool_result");
    assert_eq!(tool_part["images"][0]["media_type"], "image/png");
    assert_eq!(tool_part["images"][0]["data"], png);
    assert_eq!(tool_part["images"][0]["name"], "browser-screenshot.png");

    // Import as a new session preserves the image payload and remaps ids.
    let imported = runtime
        .import_session_json(&exported)
        .await
        .expect("import exported session");
    let imported_session = imported.session.clone().expect("imported active session");
    assert_ne!(imported_session.id, source_id);
    let imported_tool = imported
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::ToolResult {
                call_id, images, ..
            } if call_id == "call-shot" => Some(images.clone()),
            _ => None,
        })
        .expect("imported tool result");
    assert_eq!(imported_tool.len(), 1);
    assert_eq!(imported_tool[0].media_type, "image/png");
    assert_eq!(imported_tool[0].data, png);
    assert_eq!(
        imported_tool[0].name.as_deref(),
        Some("browser-screenshot.png")
    );

    // The remote/transcript DTO reuses MessagePart, so the same JSON is served
    // to the UI transcript without a second mapping.
    let transcript = runtime
        .load_session(&imported_session.id.to_string())
        .await
        .expect("load");
    let transcript_json = serde_json::to_value(&transcript).expect("transcript json");
    assert_eq!(
        transcript_json["messages"][1]["parts"][0]["images"][0]["name"],
        "browser-screenshot.png"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[test]
fn write_session_export_file_validates_payload_paths_and_writes_atomically() {
    use crate::export_file::{write_session_export_file, MAX_SESSION_EXPORT_BYTES};

    let dir = TempDir::new().expect("temp export dir");
    let root = dir.path();
    let payload = serde_json::to_string_pretty(&json!({
        "session": {"id": "session-1", "title": "Export me"},
        "workspace_path": "/work/demo",
        "messages": []
    }))
    .expect("serialize payload");

    // No extension → `.json` appended; contents are byte-exact and no temp
    // file is left behind.
    let no_extension = root.join("thread export");
    let saved = write_session_export_file(no_extension.to_str().expect("utf-8 path"), &payload)
        .expect("write export without extension");
    assert_eq!(saved, root.join("thread export.json"));
    assert_eq!(
        std::fs::read_to_string(&saved).expect("read saved export"),
        payload
    );
    let names: Vec<String> = std::fs::read_dir(root)
        .expect("read export dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec!["thread export.json"]);

    // An explicit `.json` target replaces the existing file atomically.
    let replacement = r#"{"session":{"id":"session-2"},"messages":[]}"#.to_owned();
    let saved_again = write_session_export_file(saved.to_str().expect("utf-8 path"), &replacement)
        .expect("replace existing export");
    assert_eq!(saved_again, saved);
    assert_eq!(
        std::fs::read_to_string(&saved).expect("read replaced export"),
        replacement
    );
    assert_eq!(
        std::fs::read_dir(root).expect("read export dir").count(),
        1,
        "temp files are cleaned up"
    );

    // Upper-case `.JSON` is accepted as-is.
    let upper = root.join("UPPER.JSON");
    assert_eq!(
        write_session_export_file(upper.to_str().expect("utf-8 path"), &payload)
            .expect("uppercase extension"),
        upper
    );

    // Relative paths, foreign extensions and directory targets are rejected.
    let relative = write_session_export_file("relative.json", &payload).expect_err("relative");
    assert!(relative.contains("absolute"), "{relative}");
    let foreign_extension = write_session_export_file(
        root.join("notes.txt").to_str().expect("utf-8 path"),
        &payload,
    )
    .expect_err("non-json extension");
    assert!(
        foreign_extension.contains(".json file"),
        "{foreign_extension}"
    );
    let directory_target = root.join("folder.json");
    std::fs::create_dir(&directory_target).expect("create target directory");
    let directory_error =
        write_session_export_file(directory_target.to_str().expect("utf-8 path"), &payload)
            .expect_err("directory target");
    assert!(
        directory_error.contains("is a directory"),
        "{directory_error}"
    );
    assert!(
        directory_target.is_dir(),
        "directory target must be untouched"
    );

    // Missing parent and a file-as-parent are clean errors.
    let missing_parent = root.join("missing").join("export.json");
    let missing_error =
        write_session_export_file(missing_parent.to_str().expect("utf-8 path"), &payload)
            .expect_err("missing parent");
    assert!(missing_error.contains("does not exist"), "{missing_error}");
    let blocker = root.join("blocker");
    std::fs::write(&blocker, "not a folder").expect("write blocker");
    let blocker_child = blocker.join("export.json");
    let blocker_error =
        write_session_export_file(blocker_child.to_str().expect("utf-8 path"), &payload)
            .expect_err("file parent");
    assert!(blocker_error.contains("is not a folder"), "{blocker_error}");

    // Bad payloads never touch an existing export.
    let existing = root.join("existing.json");
    std::fs::write(&existing, "original").expect("seed existing export");
    let existing_str = existing.to_str().expect("utf-8 path").to_owned();
    let empty = write_session_export_file(&existing_str, "   ").expect_err("empty payload");
    assert!(empty.contains("empty"), "{empty}");
    let invalid = write_session_export_file(&existing_str, "{not json").expect_err("invalid json");
    assert!(invalid.contains("not valid JSON"), "{invalid}");
    let oversized_payload = format!("{{\"blob\":\"{}\"}}", "a".repeat(MAX_SESSION_EXPORT_BYTES));
    let oversized =
        write_session_export_file(&existing_str, &oversized_payload).expect_err("oversized");
    assert!(oversized.contains("too large"), "{oversized}");
    assert_eq!(
        std::fs::read_to_string(&existing).expect("read existing export"),
        "original",
        "failed writes leave the previous export intact"
    );
    let empty_path = write_session_export_file("  ", &payload).expect_err("empty path");
    assert!(empty_path.contains("file path"), "{empty_path}");
}

#[test]
fn capabilities_grant_open_and_save_dialogs_only() {
    let raw = include_str!("../capabilities/default.json");
    let parsed: serde_json::Value = serde_json::from_str(raw).expect("valid capability JSON");
    let permissions: Vec<&str> = parsed["permissions"]
        .as_array()
        .expect("permissions array")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(
        permissions.contains(&"dialog:allow-open"),
        "{permissions:?}"
    );
    assert!(
        permissions.contains(&"dialog:allow-save"),
        "{permissions:?}"
    );
    for denied in [
        "dialog:default",
        "dialog:allow-message",
        "dialog:allow-ask",
        "dialog:allow-confirm",
        "fs:default",
        "fs:allow-write-text-file",
        "fs:allow-read-text-file",
        "shell:allow-execute",
        "shell:default",
        "updater:default",
        "process:default",
    ] {
        assert!(
            !permissions.contains(&denied),
            "capabilities must not grant `{denied}`: {permissions:?}"
        );
    }
    assert!(
        !permissions
            .iter()
            .any(|permission| permission.starts_with("fs:")),
        "no generic fs plugin capability may be granted: {permissions:?}"
    );
    // T38 capability hardening: scope the capability to the *main webview*
    // only. `windows: ["main"]` would also match every child webview inside
    // the main window (including the in-app browser), handing page content the
    // shell/dialog/IPC grants. `webviews` matches labels, so only the app
    // webview (label `main`) qualifies; the child `browser` webview matches
    // nothing.
    assert!(
        parsed.get("windows").is_none(),
        "capabilities must scope by `webviews`, never `windows`: {parsed}"
    );
    assert_eq!(parsed["webviews"], json!(["main"]));
}

/// T38/T45: prove the capability scoping through Tauri's real ACL resolver,
/// not just by reading the JSON. The main app webview keeps its app/plugin
/// commands; the in-app browser child webviews (labels `browser-<n>`, one per
/// tab) inside the same `main` window resolve to *nothing* — so page JavaScript
/// in any browser tab cannot invoke `bootstrap`, open dialogs/shell URLs or
/// drag the window.
#[test]
fn capability_webview_scope_keeps_main_and_excludes_child_browser_webviews() {
    use std::collections::BTreeMap;

    use tauri::utils::acl::capability::Capability;
    use tauri::utils::acl::manifest::Manifest;
    use tauri::utils::acl::resolved::Resolved;
    use tauri::utils::platform::Target;

    // Reconstruct exactly what `tauri::generate_context!()` embeds (build.rs
    // wrote these two files next to the build output): the plugin/app ACL
    // manifests and the resolved capabilities. (`generate_context!()` cannot
    // be invoked a second time in this crate — it would define the embedded
    // Info.plist symbol twice — so we resolve the same inputs the macro does
    // and hand them to the same `RuntimeAuthority` the real app uses.)
    let acl: BTreeMap<String, Manifest> = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/acl-manifests.json"
    )))
    .expect("parse generated acl-manifests.json");
    let capabilities: BTreeMap<String, Capability> =
        serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/capabilities.json")))
            .expect("parse generated capabilities.json");
    let resolved = Resolved::resolve(&acl, capabilities, Target::current()).expect("resolve ACL");
    let authority = tauri::ipc::RuntimeAuthority::new(acl, resolved);
    let local = tauri::ipc::Origin::Local;
    // Plugin/core commands are the capability-gated surface. App commands
    // (`bootstrap`, `send_prompt`, …) are not part of the ACL at all — Tauri
    // allows those to a webview only when its current URL is a *local* app
    // origin. The in-app browser child webview only ever loads remote
    // http(s)/about:blank pages (the URL policy rejects `tauri://`), so Tauri's
    // `!is_local` check rejects every app command from it too, and the
    // `webviews: ["main"]` scope below rejects the plugin/core commands.
    let scoped_commands = [
        "plugin:dialog|open",
        "plugin:dialog|save",
        "plugin:shell|open",
        "plugin:window|start_dragging",
        "plugin:notification|is_permission_granted",
    ];
    // Every tab gets its own monotonic child label (`browser-1`, `browser-2`, …).
    let child_labels = [
        crate::browser::tab_webview_label(1),
        crate::browser::tab_webview_label(2),
        crate::browser::tab_webview_label(8),
        crate::browser::tab_webview_label(99),
    ];
    for command in scoped_commands {
        assert!(
            authority
                .resolve_access(command, "main", "main", &local)
                .is_some(),
            "main webview must keep `{command}`"
        );
        for label in &child_labels {
            assert!(
                authority
                    .resolve_access(command, "main", label, &local)
                    .is_none(),
                "child browser webview `{label}` must not inherit `{command}`"
            );
        }
    }
    // Capabilities not granted to `main` stay denied (no accidental widening):
    // the updater/process plugin commands are never reachable from any webview.
    for command in ["plugin:updater|check", "plugin:process|restart"] {
        assert!(
            authority
                .resolve_access(command, "main", "main", &local)
                .is_none(),
            "`{command}` must not be granted"
        );
    }
}

/// T38: browser agent tools are appended to every runtime built with a
/// BrowserManager attached (so model/mode/workspace rebuilds keep them live),
/// and runtimes without one keep the pre-T38 tool list unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_tools_are_registered_on_the_desktop_runtime() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let browser = Arc::new(crate::browser::BrowserManager::detached());
    let runtime = AppRuntime::start(
        fixture.options().with_browser(Arc::clone(&browser)),
        event_sink,
    )
    .await;
    let names = runtime.active_tool_names().await;
    let expected = [
        "browser_navigate",
        "browser_back",
        "browser_forward",
        "browser_reload",
        "browser_snapshot",
        "browser_screenshot",
        "browser_find",
        "browser_evaluate",
        "browser_wait",
        "browser_click",
        "browser_fill",
        "browser_press",
        "browser_scroll",
        "browser_tabs_list",
        "browser_tabs_open",
        "browser_tabs_focus",
        "browser_tabs_close",
        "browser_console",
        "browser_network",
    ];
    for tool in expected {
        assert!(
            names.iter().any(|name| name == tool),
            "{tool} missing from {names:?}"
        );
    }
    // Built-in tools are still present alongside the browser set.
    for builtin in ["read", "write", "webfetch", "todowrite"] {
        assert!(
            names.iter().any(|name| name == builtin),
            "{builtin} missing"
        );
    }
    runtime.shutdown().await;

    // Without a browser manager a runtime must not advertise browser tools.
    let (plain, _plain_sink) = start_runtime(&fixture).await;
    let plain_names = plain.active_tool_names().await;
    assert!(
        !plain_names.iter().any(|name| name.starts_with("browser_")),
        "no browser manager -> no browser tools: {plain_names:?}"
    );
    plain.shutdown().await;
}

/// T38: the browser IPC commands are registered with the documented wire
/// shape and fail cleanly (never panic) before any native webview exists.
/// Real child-webview creation is verified by the live Tauri app QA; this
/// test locks the JS ↔ Rust contract (camelCase args, snake_case state,
/// policy rejection, bounds clamping, no-page errors).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_ipc_validates_policy_bounds_and_clean_errors_before_a_page_exists() {
    let app = crate::with_commands(mock_builder())
        .manage(Arc::new(crate::browser::BrowserManager::detached()))
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let initial = invoke_ipc(&webview, "browser_state", json!({})).expect("browser_state");
    assert_eq!(
        initial,
        json!({
            "page_open": false,
            "url": "",
            "title": "",
            "loading": false,
            "can_go_back": false,
            "can_go_forward": false,
            "error": null,
            "zoom": 1.0,
            "tabs": [],
            "active_tab_id": null
        })
    );

    // Unsafe schemes/credentials are rejected before any webview is created or
    // any state changes.
    for blocked in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,<h1>x</h1>",
        "blob:https://example.com/x",
        "https://user:pass@example.com/",
        "http://example.com/",
    ] {
        let error = invoke_ipc(&webview, "browser_navigate", json!({"url": blocked}))
            .expect_err("blocked URL must be rejected");
        let text = error.as_str().unwrap_or_default();
        assert!(
            text.contains("Only https://")
                || text.contains("embedded username or password")
                || text.contains("Plain http://"),
            "{blocked}: {error}"
        );
    }
    let after_blocked = invoke_ipc(&webview, "browser_state", json!({})).expect("state");
    assert_eq!(
        after_blocked["page_open"], false,
        "rejected URLs never create a page"
    );
    assert_eq!(
        after_blocked["tabs"],
        json!([]),
        "rejected URLs never create a tab"
    );

    // Valid URL: the detached/mock host has no real window, so the command
    // returns the stable clean error instead of panicking.
    let error = invoke_ipc(
        &webview,
        "browser_navigate",
        json!({"url": "https://example.com"}),
    )
    .expect_err("no window in test host");
    assert_eq!(error, json!(crate::browser::NO_WINDOW_ERROR));
    let after_failed_nav = invoke_ipc(&webview, "browser_state", json!({})).expect("state");
    assert_eq!(after_failed_nav["page_open"], false);
    assert_eq!(
        after_failed_nav["tabs"],
        json!([]),
        "a failed first navigation rolls its temporary tab back"
    );

    for command in [
        "browser_back",
        "browser_forward",
        "browser_reload",
        "browser_stop",
    ] {
        let error = invoke_ipc(&webview, command, json!({})).expect_err(command);
        let text = error.as_str().unwrap_or_default();
        assert!(text.contains("No page is loaded"), "{command}: {error}");
    }

    // Bounds + visibility are accepted (clamped) before any page exists; the
    // state stays page-less and the call never fails.
    let state = invoke_ipc(
        &webview,
        "browser_set_bounds",
        json!({"visible": true, "x": -10, "y": 20, "w": 0, "h": 600}),
    )
    .expect("browser_set_bounds");
    assert_eq!(state["page_open"], false);
    invoke_ipc(
        &webview,
        "browser_set_bounds",
        json!({"visible": false, "x": 0, "y": 0, "w": 1, "h": 1}),
    )
    .expect("hide bounds");

    // Focus without a page is a harmless no-op.
    invoke_ipc(&webview, "browser_focus", json!({})).expect("focus no-op");

    // External open uses the same hardened URL policy (no shell/JS/file).
    for blocked in ["javascript:alert(1)", "file:///etc/passwd", "about:blank"] {
        let error = invoke_ipc(&webview, "browser_open_external", json!({"url": blocked}))
            .expect_err("blocked external URL");
        let text = error.as_str().unwrap_or_default();
        assert!(text.contains("Only https://"), "{blocked}: {error}");
    }
}

/// T45: browser tab IPC — open (blank/url), focus, close (right neighbour /
/// last-tab replacement), the 8-tab limit and close-all, with the documented
/// camelCase wire args and clean errors. Real per-tab webview creation is
/// verified by the live native QA; this is the JS ↔ Rust contract.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_tab_ipc_opens_focuses_closes_tabs_and_enforces_the_limit() {
    let app = crate::with_commands(mock_builder())
        .manage(Arc::new(crate::browser::BrowserManager::detached()))
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Blank tab via `browser_tabs_open {}`.
    let state = invoke_ipc(&webview, "browser_tabs_open", json!({})).expect("open blank tab");
    let first = state["active_tab_id"]
        .as_str()
        .expect("active tab id")
        .to_owned();
    assert!(first.starts_with("tab_"), "{first}");
    assert_eq!(state["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["tabs"][0]["id"], json!(first));
    assert_eq!(state["tabs"][0]["active"], true);
    assert_eq!(state["page_open"], false);
    assert_eq!(state["url"], "");
    // T53: every tab reports its zoom; new tabs / an empty browser start at 100%.
    assert_eq!(state["zoom"], json!(1.0));
    assert_eq!(state["tabs"][0]["zoom"], json!(1.0));

    // Invalid URL: rejected before creating a tab or changing the active one.
    let error = invoke_ipc(
        &webview,
        "browser_tabs_open",
        json!({"url": "javascript:alert(1)"}),
    )
    .expect_err("blocked tab url");
    assert!(
        error.as_str().unwrap_or_default().contains("Only https://"),
        "{error}"
    );
    let state = invoke_ipc(&webview, "browser_state", json!({})).expect("state");
    assert_eq!(state["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["active_tab_id"], json!(first));

    // Valid URL in the detached test host: clean NO_WINDOW error; the fresh tab
    // is rolled back and the existing tab stays active.
    let error = invoke_ipc(
        &webview,
        "browser_tabs_open",
        json!({"url": "https://example.com"}),
    )
    .expect_err("no window");
    assert_eq!(error, json!(crate::browser::NO_WINDOW_ERROR));
    let state = invoke_ipc(&webview, "browser_state", json!({})).expect("state");
    assert_eq!(state["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["active_tab_id"], json!(first));

    // Second blank tab becomes active; focus switches back to the first.
    let state = invoke_ipc(&webview, "browser_tabs_open", json!({})).expect("second tab");
    let second = state["active_tab_id"]
        .as_str()
        .expect("second active")
        .to_owned();
    assert_ne!(first, second);
    assert_eq!(state["tabs"].as_array().map(Vec::len), Some(2));

    let state =
        invoke_ipc(&webview, "browser_tabs_focus", json!({"tabId": first})).expect("focus first");
    assert_eq!(state["active_tab_id"], json!(first));
    assert_eq!(state["tabs"][0]["active"], true);
    assert_eq!(state["tabs"][1]["active"], false);

    // Unknown ids are clean errors (no state change).
    let error = invoke_ipc(&webview, "browser_tabs_focus", json!({"tabId": "tab_nope"}))
        .expect_err("focus unknown");
    assert!(
        error
            .as_str()
            .unwrap_or_default()
            .contains("Unknown browser tab"),
        "{error}"
    );
    let error = invoke_ipc(&webview, "browser_tabs_close", json!({"tabId": "tab_nope"}))
        .expect_err("close unknown");
    assert!(
        error
            .as_str()
            .unwrap_or_default()
            .contains("Unknown browser tab"),
        "{error}"
    );

    // Closing the active tab selects its right neighbour.
    let state =
        invoke_ipc(&webview, "browser_tabs_close", json!({"tabId": first})).expect("close first");
    assert_eq!(state["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["active_tab_id"], json!(second));
    assert_eq!(state["tabs"][0]["active"], true);

    // Closing the last tab leaves one fresh blank tab (new id, no page).
    let state =
        invoke_ipc(&webview, "browser_tabs_close", json!({"tabId": second})).expect("close last");
    let fresh = state["active_tab_id"]
        .as_str()
        .expect("fresh tab")
        .to_owned();
    assert_ne!(fresh, second);
    assert_eq!(state["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["page_open"], false);

    // Fill up to the 8-tab limit, then the 9th open is a clean error.
    for _ in 1..crate::browser::MAX_BROWSER_TABS {
        invoke_ipc(&webview, "browser_tabs_open", json!({})).expect("fill tabs");
    }
    let full = invoke_ipc(&webview, "browser_state", json!({})).expect("state");
    assert_eq!(full["tabs"].as_array().map(Vec::len), Some(8));
    let error = invoke_ipc(&webview, "browser_tabs_open", json!({})).expect_err("ninth tab");
    assert!(
        error
            .as_str()
            .unwrap_or_default()
            .contains("Too many tabs."),
        "{error}"
    );

    // Close-all (leaving the workbench / workspace switch) resets the manager.
    let state = invoke_ipc(&webview, "browser_close_all", json!({})).expect("close all");
    assert_eq!(state["tabs"], json!([]));
    assert_eq!(state["active_tab_id"], json!(null));
    assert_eq!(state["page_open"], false);
    // Idempotent.
    let state = invoke_ipc(&webview, "browser_close_all", json!({})).expect("close all again");
    assert_eq!(state["tabs"], json!([]));
}

/// T76: diagnostics IPC — the documented wire contract (camelCase args like
/// `tabId`/`failedOnly`, camelCase result fields), clean argument validation
/// before any page lookup, clean no-page / unknown-tab / blank-tab errors for
/// both read and clear, and no state change. Real console/network capture is
/// exercised by the live native WKWebView QA; parsing, redaction and bounds
/// are unit-tested in `browser_diag`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_diagnostics_ipc_validates_inputs_and_fails_cleanly_without_a_page() {
    let app = crate::with_commands(mock_builder())
        .manage(Arc::new(crate::browser::BrowserManager::detached()))
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Invalid arguments are clean strings, before any page/tab lookup.
    for (command, bad) in [
        ("browser_console", json!({"limit": 0})),
        ("browser_console", json!({"limit": 401})),
        ("browser_console", json!({"limit": -1})),
        ("browser_console", json!({"level": "verbose"})),
        ("browser_console", json!({"clear": "yes"})),
        ("browser_console", json!({"limit": "ten"})),
        ("browser_network", json!({"limit": 0})),
        ("browser_network", json!({"limit": 251})),
        ("browser_network", json!({"failedOnly": "yes"})),
    ] {
        let error = invoke_ipc(&webview, command, bad.clone())
            .expect_err("invalid diagnostics arguments must be rejected");
        assert!(
            error.is_string(),
            "{command} {bad}: expected clean string error, got {error}"
        );
        if let Some(text) = error.as_str() {
            assert!(
                text.contains("limit must be between")
                    || text.contains("Unknown console level")
                    || text.contains("invalid type"),
                "{command} {bad}: {error}"
            );
        }
    }

    // No tabs at all: the calm no-page message for read and clear alike.
    for command in ["browser_console", "browser_network"] {
        for args in [json!({}), json!({"clear": true})] {
            let error = invoke_ipc(&webview, command, args.clone()).expect_err("no page");
            assert_eq!(
                error,
                json!("No page is loaded. Open a page in the Browser tab first."),
                "{command} {args}"
            );
        }
    }

    // An unknown explicit tab id is a clean, distinct error.
    for command in ["browser_console", "browser_network"] {
        let error =
            invoke_ipc(&webview, command, json!({"tabId": "tab_nope"})).expect_err("unknown tab");
        assert!(
            error
                .as_str()
                .unwrap_or_default()
                .contains("Unknown browser tab"),
            "{command}: {error}"
        );
    }

    // A blank tab exists but has no page/webview: clean per-tab error, read and
    // clear alike; no diagnostics state is created.
    let state = invoke_ipc(&webview, "browser_tabs_open", json!({})).expect("blank tab");
    let tab = state["active_tab_id"]
        .as_str()
        .expect("active tab id")
        .to_owned();
    for command in ["browser_console", "browser_network"] {
        for args in [json!({"tabId": tab}), json!({"tabId": tab, "clear": true})] {
            let error = invoke_ipc(&webview, command, args.clone()).expect_err("blank tab");
            assert!(
                error
                    .as_str()
                    .unwrap_or_default()
                    .contains("No page is loaded in tab"),
                "{command} {args}: {error}"
            );
        }
        let error = invoke_ipc(&webview, command, json!({})).expect_err("blank active tab");
        assert_eq!(
            error,
            json!("No page is loaded. Open a page in the Browser tab first.")
        );
    }

    // Valid limit/level/failedOnly arguments pass validation and reach the same
    // clean no-page error (the wire names are camelCase for commands).
    let error = invoke_ipc(
        &webview,
        "browser_console",
        json!({"limit": 1, "level": "exception", "clear": false}),
    )
    .expect_err("no page with valid console args");
    assert_eq!(
        error,
        json!("No page is loaded. Open a page in the Browser tab first.")
    );
    let error = invoke_ipc(
        &webview,
        "browser_network",
        json!({"limit": 250, "failedOnly": true}),
    )
    .expect_err("no page with valid network args");
    assert_eq!(
        error,
        json!("No page is loaded. Open a page in the Browser tab first.")
    );
    let state = invoke_ipc(&webview, "browser_state", json!({})).expect("state");
    assert_eq!(state["tabs"].as_array().map(Vec::len), Some(1));
    assert_eq!(state["page_open"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn browser_find_zoom_selection_ipc_validates_inputs_and_fails_cleanly_without_a_page() {
    let app = crate::with_commands(mock_builder())
        .manage(Arc::new(crate::browser::BrowserManager::detached()))
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Input validation happens before any page lookup, so these errors are the
    // same with or without a tab and never require a native webview.
    let empty = invoke_ipc(&webview, "browser_find", json!({"query": "   "})).expect_err("empty");
    assert_eq!(empty, json!("Enter text to find."));
    let long = invoke_ipc(&webview, "browser_find", json!({"query": "x".repeat(201)}))
        .expect_err("long query");
    assert!(
        long.as_str()
            .unwrap_or_default()
            .contains("Search text is too long"),
        "{long}"
    );
    let bad_step = invoke_ipc(
        &webview,
        "browser_find",
        json!({"query": "hello", "step": "sideways"}),
    )
    .expect_err("bad step");
    assert!(
        bad_step
            .as_str()
            .unwrap_or_default()
            .contains("Unknown find step"),
        "{bad_step}"
    );
    let bad_zoom =
        invoke_ipc(&webview, "browser_zoom", json!({"action": "sideways"})).expect_err("bad zoom");
    assert!(
        bad_zoom
            .as_str()
            .unwrap_or_default()
            .contains("Unknown zoom action"),
        "{bad_zoom}"
    );

    // No tab / no page: find, zoom and selection are clean NO_PAGE errors.
    for (command, args) in [
        ("browser_find", json!({"query": "hello", "step": "new"})),
        ("browser_find", json!({"query": "hello"})),
        ("browser_zoom", json!({"action": "in"})),
        ("browser_zoom", json!({"action": "out"})),
        ("browser_zoom", json!({"action": "reset"})),
        ("browser_selection", json!({})),
    ] {
        let error = invoke_ipc(&webview, command, args).expect_err("no page");
        assert_eq!(
            error,
            json!(crate::browser::NO_PAGE_ERROR),
            "{command}: {error}"
        );
    }
    // Clearing is an idempotent no-op without a page.
    invoke_ipc(&webview, "browser_find_clear", json!({})).expect("clear find no page");
    invoke_ipc(&webview, "browser_clear_selection", json!({})).expect("clear selection no page");

    // A blank tab has no native page: same clean errors, tab state untouched.
    let state = invoke_ipc(&webview, "browser_tabs_open", json!({})).expect("open blank");
    assert_eq!(state["zoom"], json!(1.0));
    assert_eq!(state["tabs"][0]["zoom"], json!(1.0));
    let error = invoke_ipc(
        &webview,
        "browser_find",
        json!({"query": "hello", "step": "next"}),
    )
    .expect_err("blank tab find");
    assert_eq!(error, json!(crate::browser::NO_PAGE_ERROR));
    let error =
        invoke_ipc(&webview, "browser_zoom", json!({"action": "in"})).expect_err("blank zoom");
    assert_eq!(error, json!(crate::browser::NO_PAGE_ERROR));
    let error = invoke_ipc(&webview, "browser_selection", json!({})).expect_err("blank selection");
    assert_eq!(error, json!(crate::browser::NO_PAGE_ERROR));
    let state = invoke_ipc(&webview, "browser_state", json!({})).expect("state");
    assert_eq!(state["zoom"], json!(1.0));
    assert_eq!(state["page_open"], false);
    invoke_ipc(&webview, "browser_find_clear", json!({})).expect("clear find blank");
    invoke_ipc(&webview, "browser_clear_selection", json!({})).expect("clear selection blank");

    let state = invoke_ipc(&webview, "browser_close_all", json!({})).expect("close all");
    assert_eq!(state["tabs"], json!([]));
    assert_eq!(state["zoom"], json!(1.0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn export_session_json_can_target_a_workspace_session_and_rejects_foreign_ids() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    let first = runtime.new_session().await.expect("first session");
    runtime
        .rename_session("First thread")
        .await
        .expect("rename first");
    let second = runtime.new_session().await.expect("second session");
    runtime
        .rename_session("Second thread")
        .await
        .expect("rename second");
    assert_ne!(first.session.id, second.session.id);

    // Active export stays the default.
    let active: serde_json::Value = serde_json::from_str(
        &runtime
            .export_session_json(None)
            .await
            .expect("active export"),
    )
    .expect("parse active export");
    assert_eq!(active["session"]["id"], second.session.id.to_string());
    assert_eq!(active["session"]["title"], "Second thread");

    // An explicit id exports a non-active thread without switching the active one.
    let target = runtime
        .export_session_json(Some(&first.session.id.to_string()))
        .await
        .expect("export first by id");
    let target_value: serde_json::Value =
        serde_json::from_str(&target).expect("parse target export");
    assert_eq!(target_value["session"]["id"], first.session.id.to_string());
    assert_eq!(target_value["session"]["title"], "First thread");
    assert_eq!(target_value["messages"].as_array().map(Vec::len), Some(0));
    let still_active = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(
        still_active.session.map(|session| session.id),
        Some(second.session.id)
    );

    let unknown = runtime
        .export_session_json(Some(&Uuid::new_v4().to_string()))
        .await
        .expect_err("unknown export id");
    assert!(unknown.contains("was not found"), "{unknown}");
    let malformed = runtime
        .export_session_json(Some("not-a-uuid"))
        .await
        .expect_err("malformed export id");
    assert!(malformed.contains("invalid session id"), "{malformed}");

    // A session from another workspace is never exported.
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    let foreign = repository
        .create_session(
            &opencode_storage::repository::NewSession::new("/somewhere/else", TEST_MODEL)
                .with_title("Foreign export"),
        )
        .expect("foreign session");
    drop(repository);
    let rejected = runtime
        .export_session_json(Some(&foreign.id.to_string()))
        .await
        .expect_err("cross-workspace export");
    assert!(
        rejected.contains("belongs to a different workspace"),
        "{rejected}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Reasoning variants (T6.1)
// ---------------------------------------------------------------------------

/// Rewrite the fixture catalog with reasoning-capable Anthropic models plus
/// OpenAI/Meta models so variant availability and model-switch resets can be
/// exercised without touching the default fixture used by older tests.
fn write_reasoning_models(path: &Path, base_url: &str) {
    let catalog = format!(
        "[[providers]]\n\
         id = \"anthropic\"\n\
         kind = \"anthropic\"\n\
         base_url = \"{base_url}\"\n\
         api_key_env = \"{TEST_API_KEY_ENV}\"\n\n\
         [[providers]]\n\
         id = \"openai\"\n\
         kind = \"openai_compat\"\n\
         base_url = \"{base_url}\"\n\
         api_key_env = \"TRUONGCODE_DESKTOP_TEST_UNUSED_OPENAI_KEY\"\n\n\
         [[providers]]\n\
         id = \"meta\"\n\
         kind = \"openai_compat\"\n\
         base_url = \"{base_url}\"\n\
         api_key_env = \"TRUONGCODE_DESKTOP_TEST_UNUSED_META_KEY\"\n\n\
         [[models]]\n\
         id = \"{TEST_MODEL}\"\n\
         provider = \"anthropic\"\n\
         context_window = 200000\n\
         max_output = 16384\n\
         supports_thinking = true\n\
         supports_caching = false\n\
         input_cost_per_mtok = 1.0\n\
         output_cost_per_mtok = 2.0\n\n\
         [[models]]\n\
         id = \"{CHEAP_MODEL}\"\n\
         provider = \"anthropic\"\n\
         context_window = 100000\n\
         max_output = 8192\n\
         supports_thinking = true\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.5\n\
         output_cost_per_mtok = 1.0\n\n\
         [[models]]\n\
         id = \"gpt-test\"\n\
         provider = \"openai\"\n\
         context_window = 1000000\n\
         max_output = 32768\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 2.0\n\
         output_cost_per_mtok = 8.0\n\n\
         [[models]]\n\
         id = \"muse-test\"\n\
         provider = \"meta\"\n\
         context_window = 1048576\n\
         max_output = 32768\n\
         supports_thinking = false\n\
         supports_caching = false\n\
         input_cost_per_mtok = 0.0\n\
         output_cost_per_mtok = 0.0\n"
    );
    std::fs::write(path, catalog).expect("write reasoning models catalog");
}

fn enable_reasoning_catalog(fixture: &WorkspaceFixture, base_url: &str) {
    let path = fixture
        .paths
        .model_catalog
        .as_ref()
        .expect("fixture has an external model catalog");
    write_reasoning_models(path, base_url);
    fixture
        .paths
        .auth_store()
        .save_api_key("openai", "desktop-test-openai-key")
        .expect("seed openai test key");
    fixture
        .paths
        .auth_store()
        .save_api_key("meta", "desktop-test-meta-key")
        .expect("seed meta test key");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reasoning_variants_follow_the_catalog_and_model_switches_reset_to_default() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    // Anthropic thinking model: Default + Low..Max, current = Default.
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(snapshot.model_id, TEST_MODEL);
    assert_eq!(snapshot.reasoning_effort, None);
    let variant_ids: Vec<&str> = snapshot
        .reasoning_variants
        .iter()
        .map(|variant| variant.id.as_str())
        .collect();
    assert_eq!(
        variant_ids,
        vec!["default", "low", "medium", "high", "xhigh", "max"]
    );
    let labels: Vec<&str> = snapshot
        .reasoning_variants
        .iter()
        .map(|variant| variant.label.as_str())
        .collect();
    assert_eq!(
        labels,
        vec!["Default", "Low", "Medium", "High", "XHigh", "Max"]
    );

    // Catalog-driven availability: Muse (provider `meta`, supports_thinking
    // false) still gets all variants; GPT-4.1-style non-reasoning only Default.
    let models = &snapshot.models;
    let variants_for = |id: &str| -> Vec<String> {
        models
            .iter()
            .find(|model| model.id == id)
            .expect("model in catalog")
            .reasoning_variants
            .iter()
            .map(|variant| variant.id.clone())
            .collect()
    };
    assert_eq!(variants_for("gpt-test"), vec!["default"]);
    assert_eq!(
        variants_for("muse-test"),
        vec!["default", "low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(variants_for(TEST_MODEL).len(), 6);

    // Selecting a variant: snapshot updates, session/messages/model preserved.
    let created = runtime.new_session().await.expect("new session");
    let session_id = created.session.id;
    let chosen = runtime
        .set_reasoning_effort(Some("max"))
        .await
        .expect("select Max");
    assert_eq!(chosen.reasoning_effort, Some(ReasoningEffort::Max));
    assert_eq!(chosen.model_id, TEST_MODEL);
    assert_eq!(
        chosen.session.as_ref().map(|session| session.id),
        Some(session_id),
        "active session preserved across the effort rebuild"
    );
    assert_eq!(chosen.reasoning_variants, snapshot.reasoning_variants);
    // No-op for the already-selected variant and for Default on Default.
    let again = runtime
        .set_reasoning_effort(Some("max"))
        .await
        .expect("same variant no-op");
    assert_eq!(again.reasoning_effort, Some(ReasoningEffort::Max));
    let default_again = runtime
        .set_reasoning_effort(None)
        .await
        .expect("return to default");
    assert_eq!(default_again.reasoning_effort, None);
    assert_eq!(
        default_again.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(
        runtime
            .set_reasoning_effort(None)
            .await
            .expect("default no-op")
            .reasoning_effort,
        None
    );

    // Invalid/unsupported values are clean errors and change nothing.
    let unknown = runtime
        .set_reasoning_effort(Some("turbo"))
        .await
        .expect_err("unknown variant");
    assert!(
        unknown.contains("unknown reasoning effort `turbo`"),
        "{unknown}"
    );
    let minimal = runtime
        .set_reasoning_effort(Some("minimal"))
        .await
        .expect_err("minimal is not a desktop variant");
    assert!(
        minimal.contains("reasoning effort `minimal` is not supported by model"),
        "{minimal}"
    );
    assert_eq!(
        runtime
            .bootstrap()
            .await
            .expect("unchanged")
            .reasoning_effort,
        None
    );

    // Switching models resets the variant to Default and exposes the new
    // model's availability; unsupported variants error cleanly.
    runtime
        .set_reasoning_effort(Some("high"))
        .await
        .expect("select High");
    let gpt = runtime
        .set_model("gpt-test")
        .await
        .expect("switch to gpt-test");
    assert_eq!(gpt.model_id, "gpt-test");
    assert_eq!(gpt.reasoning_effort, None, "model switch resets to Default");
    assert_eq!(
        gpt.reasoning_variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        vec!["default"],
        "non-reasoning model exposes only Default"
    );
    let unsupported = runtime
        .set_reasoning_effort(Some("high"))
        .await
        .expect_err("high unsupported on gpt-test");
    assert!(
        unsupported.contains("reasoning effort `high` is not supported by model `gpt-test`"),
        "{unsupported}"
    );
    assert_eq!(
        runtime.bootstrap().await.expect("still gpt-test").model_id,
        "gpt-test"
    );

    // Muse (provider meta, supports_thinking=false) offers Max and accepts it.
    let muse = runtime
        .set_model("muse-test")
        .await
        .expect("switch to muse-test");
    assert_eq!(muse.model_id, "muse-test");
    assert_eq!(
        muse.reasoning_effort, None,
        "model switch resets to Default"
    );
    assert_eq!(
        muse.reasoning_variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        vec!["default", "low", "medium", "high", "xhigh", "max"]
    );
    let muse_max = runtime
        .set_reasoning_effort(Some("max"))
        .await
        .expect("Muse accepts Max");
    assert_eq!(muse_max.reasoning_effort, Some(ReasoningEffort::Max));
    assert_eq!(
        muse_max.session.as_ref().map(|session| session.id),
        Some(session_id),
        "session still active after model + effort rebuilds"
    );
    // Switching back resets again.
    let back = runtime
        .set_model(TEST_MODEL)
        .await
        .expect("back to test-model");
    assert_eq!(back.reasoning_effort, None);
    assert_eq!(back.model_id, TEST_MODEL);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_reasoning_effort_persists_globally_and_reaches_runner_requests() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("First answer with Max")),
        ScriptedTurn::new(text_turn("Second answer with Default")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config has a parent"),
    )
    .expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        "default_model = \"test-model\"\n\n[permissions]\nedit = \"ask\"\n",
    )
    .expect("seed global config");
    let (runtime, _sink) = start_runtime(&fixture).await;
    runtime.new_session().await.expect("new session");

    // Select Max: persisted globally, Anthropic request carries the mapped budget.
    let snapshot = runtime
        .set_reasoning_effort(Some("max"))
        .await
        .expect("select Max");
    assert_eq!(snapshot.reasoning_effort, Some(ReasoningEffort::Max));
    let config = read_global_config(&fixture.paths.global_config).expect("read global config");
    assert_eq!(
        config.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("max")
    );
    assert_eq!(
        config.get("default_model").and_then(toml::Value::as_str),
        Some(TEST_MODEL),
        "existing config keys preserved"
    );
    let permissions = config
        .get("permissions")
        .and_then(toml::Value::as_table)
        .expect("permissions preserved");
    assert_eq!(
        permissions.get("edit").and_then(toml::Value::as_str),
        Some("ask")
    );
    runtime
        .send_prompt("Explain the reasoning budget.")
        .await
        .expect("send prompt with Max");
    wait_until_idle(&runtime, Duration::from_secs(10)).await;
    let max_bodies: Vec<String> = provider
        .requests()
        .into_iter()
        .filter(|body| !body.contains("You create short titles"))
        .collect();
    assert!(!max_bodies.is_empty(), "main model request recorded");
    let max_body: serde_json::Value =
        serde_json::from_str(&max_bodies[0]).expect("parse anthropic request body");
    assert_eq!(max_body["thinking"]["type"], "enabled");
    assert_eq!(max_body["thinking"]["budget_tokens"], 16_000);
    assert_eq!(max_body["max_tokens"], 16_384);

    // Default: request omits `thinking` entirely; config records "default".
    let default_snapshot = runtime
        .set_reasoning_effort(None)
        .await
        .expect("select Default");
    assert_eq!(default_snapshot.reasoning_effort, None);
    let config = read_global_config(&fixture.paths.global_config).expect("read global config");
    assert_eq!(
        config.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("default")
    );
    let request_count_before = provider.request_count();
    runtime
        .send_prompt("Now without extra reasoning.")
        .await
        .expect("send prompt with Default");
    wait_until_idle(&runtime, Duration::from_secs(10)).await;
    let all = provider.requests();
    let new_bodies: Vec<String> = all
        .into_iter()
        .skip(request_count_before)
        .filter(|body| !body.contains("You create short titles"))
        .collect();
    assert!(!new_bodies.is_empty(), "second main model request recorded");
    let default_body: serde_json::Value =
        serde_json::from_str(&new_bodies[0]).expect("parse second anthropic request body");
    assert!(
        default_body.get("thinking").is_none(),
        "Default variant must omit the Anthropic thinking block: {default_body}"
    );

    // Persisted choice survives a restart: select High, shut down, restart.
    runtime
        .set_reasoning_effort(Some("high"))
        .await
        .expect("select High");
    runtime.shutdown().await;
    let (restarted, _sink2) = start_runtime(&fixture).await;
    let boot = restarted
        .bootstrap()
        .await
        .expect("bootstrap after restart");
    assert_eq!(
        boot.reasoning_effort,
        Some(ReasoningEffort::High),
        "persisted reasoning_effort applies on the next launch"
    );
    assert_eq!(boot.model_id, TEST_MODEL);
    // A new session inherits the same runtime-level variant.
    restarted
        .new_session()
        .await
        .expect("new session after restart");
    assert_eq!(
        restarted
            .bootstrap()
            .await
            .expect("snapshot")
            .reasoning_effort,
        Some(ReasoningEffort::High)
    );
    // Model switch resets to Default and persists that reset for the next launch.
    restarted
        .set_model("muse-test")
        .await
        .expect("switch model resets variant");
    let config = read_global_config(&fixture.paths.global_config).expect("read global config");
    assert_eq!(
        config.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("default")
    );
    restarted.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Session actions: fork, delete, workspace-relative path (T6.2)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_session_copies_history_with_fresh_message_ids_and_leaves_the_source_untouched() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let source = runtime.new_session().await.expect("source session");
    let source_id = source.session.id;
    runtime
        .rename_session("Source thread")
        .await
        .expect("rename source");
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    let m1 = Uuid::new_v4();
    let m2 = Uuid::new_v4();
    let m3 = Uuid::new_v4();
    let step_meta: MessagePart = serde_json::from_value(json!({
        "type": "step_meta",
        "model_id": "test-model",
        "input_tokens": 100,
        "output_tokens": 20,
        "cache_read_tokens": 0,
        "cache_write_tokens": 0,
        "cost_usd": 0.001,
    }))
    .expect("step meta part");
    let source_messages = vec![
        Message {
            id: m1,
            session_id: source_id,
            role: Role::User,
            parts: vec![MessagePart::Text {
                text: "Hello fork".to_owned(),
            }],
            created_at: 1_700_000_000_000,
        },
        Message {
            id: m2,
            session_id: source_id,
            role: Role::Assistant,
            parts: vec![
                MessagePart::Text {
                    text: "Answer with tools".to_owned(),
                },
                MessagePart::ToolCall {
                    call_id: "call-1".to_owned(),
                    name: "read".to_owned(),
                    arguments: json!({"path": "README.md"}),
                },
            ],
            created_at: 1_700_000_001_000,
        },
        Message {
            id: m3,
            session_id: source_id,
            role: Role::User,
            parts: vec![
                MessagePart::ToolResult {
                    call_id: "call-1".to_owned(),
                    name: "read".to_owned(),
                    output: "file body".to_owned(),
                    is_error: false,
                    truncated: false,
                    images: Vec::new(),
                },
                MessagePart::Compaction {
                    summary: "Summary of the source".to_owned(),
                    compacted_up_to_message_id: m1,
                },
                step_meta,
            ],
            created_at: 1_700_000_002_000,
        },
    ];
    for message in &source_messages {
        repository
            .append_message(message)
            .expect("append source message");
    }
    let source_before = repository
        .get_session(source_id)
        .expect("get source")
        .expect("source exists");
    let source_message_ids_before: Vec<Uuid> = repository
        .load_messages(source_id)
        .expect("load source messages")
        .iter()
        .map(|message| message.id)
        .collect();
    drop(repository);
    let workspace_key = runtime.bootstrap().await.expect("bootstrap").workspace_path;

    // Fork the active session explicitly by id.
    let fork = runtime
        .fork_session(Some(&source_id.to_string()))
        .await
        .expect("fork session");
    let fork_id = fork.session.as_ref().expect("active fork").id;
    assert_ne!(fork_id, source_id, "fork is a new session");
    assert_eq!(
        fork.session.as_ref().map(|session| session.title.as_str()),
        Some("Source thread (fork)")
    );
    assert_eq!(
        fork.session.as_ref().map(|session| session.parent_id),
        Some(None),
        "fork is top-level"
    );
    assert_eq!(fork.workspace_path, workspace_key);
    assert_eq!(fork.mode, AgentMode::Build);
    assert_eq!(fork.model_id, TEST_MODEL);
    assert_eq!(fork.sessions.len(), 2);
    assert_eq!(
        fork.sessions
            .iter()
            .filter(|session| session.id == fork_id)
            .count(),
        1
    );
    assert!(fork.sessions.iter().any(|session| session.id == source_id));
    // Message fidelity: same count/order/roles/parts, fresh ids.
    assert_eq!(fork.messages.len(), 3);
    assert_eq!(
        fork.messages
            .iter()
            .map(|message| message.role)
            .collect::<Vec<_>>(),
        vec![Role::User, Role::Assistant, Role::User]
    );
    let fork_ids: Vec<Uuid> = fork.messages.iter().map(|message| message.id).collect();
    assert!(fork_ids
        .iter()
        .all(|id| !source_message_ids_before.contains(id)));
    let unique: std::collections::BTreeSet<Uuid> = fork_ids.iter().copied().collect();
    assert_eq!(unique.len(), 3, "fresh message ids are unique");
    assert_eq!(
        serde_json::to_value(&fork.messages[1].parts).expect("fork parts json"),
        serde_json::to_value(&source_messages[1].parts).expect("source parts json"),
        "all part types (text, tool call) are copied verbatim"
    );
    assert_eq!(fork.messages[2].parts.len(), 3);
    assert_eq!(
        serde_json::to_value(&fork.messages[2].parts[0]).expect("tool result json"),
        serde_json::to_value(&source_messages[2].parts[0]).expect("source tool result json"),
        "tool results keep call ids/name/output/error flags"
    );
    assert_eq!(
        serde_json::to_value(&fork.messages[2].parts[2]).expect("step meta json"),
        serde_json::to_value(&source_messages[2].parts[2]).expect("source step meta json"),
        "step metadata is copied verbatim"
    );
    let MessagePart::Compaction {
        summary,
        compacted_up_to_message_id,
    } = &fork.messages[2].parts[1]
    else {
        panic!("fork compaction part missing");
    };
    assert_eq!(summary, "Summary of the source");
    assert_eq!(
        *compacted_up_to_message_id, fork_ids[0],
        "compaction pointer is remapped to the copied first message"
    );
    assert_ne!(*compacted_up_to_message_id, m1);

    // The source is untouched (title, updated_at, messages, compaction target).
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    let source_after = repository
        .get_session(source_id)
        .expect("get source after fork")
        .expect("source still exists");
    assert_eq!(source_after.title, "Source thread");
    assert_eq!(source_after.updated_at, source_before.updated_at);
    let source_after_messages = repository
        .load_messages(source_id)
        .expect("load source after fork");
    assert_eq!(
        source_after_messages
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        source_message_ids_before
    );
    let MessagePart::Compaction {
        compacted_up_to_message_id: source_target,
        ..
    } = &source_after_messages[2].parts[1]
    else {
        panic!("source compaction part missing");
    };
    assert_eq!(*source_target, m1);
    let fresh_source = runtime.bootstrap().await.expect("bootstrap after fork");
    assert_eq!(
        fresh_source.session.as_ref().map(|session| session.id),
        Some(fork_id),
        "the fork becomes the active session"
    );
    assert_eq!(fresh_source.messages.len(), 3);

    // Forking the active session via `None` works for an empty history too.
    let empty_source = runtime.new_session().await.expect("empty source");
    let empty_fork = runtime.fork_session(None).await.expect("fork active empty");
    assert_ne!(
        empty_fork.session.as_ref().map(|session| session.id),
        Some(empty_source.session.id)
    );
    assert_eq!(
        empty_fork
            .session
            .as_ref()
            .map(|session| session.title.as_str()),
        Some("Untitled session (fork)")
    );
    assert!(empty_fork.messages.is_empty());

    // Long source titles are truncated so "{title} (fork)" fits in 120 chars.
    let long_title = "a".repeat(120);
    let long_source = repository
        .create_session(
            &opencode_storage::repository::NewSession::new(workspace_key.as_str(), TEST_MODEL)
                .with_title(long_title),
        )
        .expect("long source");
    let long_fork = runtime
        .fork_session(Some(&long_source.id.to_string()))
        .await
        .expect("fork long title");
    let long_fork_title = long_fork
        .session
        .as_ref()
        .map(|session| session.title.clone())
        .expect("long fork active");
    assert_eq!(ArrayChars(&long_fork_title).count(), 120);
    assert!(long_fork_title.ends_with(" (fork)"));
    assert_eq!(
        long_fork_title.chars().take(113).collect::<String>(),
        "a".repeat(113)
    );
    drop(repository);

    // Unknown, malformed and cross-workspace ids are clean errors.
    let unknown = runtime
        .fork_session(Some(&Uuid::new_v4().to_string()))
        .await
        .expect_err("unknown fork id");
    assert!(unknown.contains("was not found"), "{unknown}");
    let malformed = runtime
        .fork_session(Some("not-a-uuid"))
        .await
        .expect_err("malformed");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    let foreign = repository
        .create_session(
            &opencode_storage::repository::NewSession::new("/somewhere/else", TEST_MODEL)
                .with_title("Foreign thread"),
        )
        .expect("foreign session");
    drop(repository);
    let rejected = runtime
        .fork_session(Some(&foreign.id.to_string()))
        .await
        .expect_err("cross-workspace fork");
    assert!(
        rejected.contains("belongs to a different workspace"),
        "{rejected}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// Small helper for counting Unicode code points in a test title.
struct ArrayChars<'a>(&'a str);
impl Iterator for ArrayChars<'_> {
    type Item = char;
    fn next(&mut self) -> Option<char> {
        let mut chars = self.0.chars();
        let first = chars.next()?;
        self.0 = chars.as_str();
        Some(first)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_session_active_falls_back_to_newest_thread_and_last_delete_clears_to_new_thread() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let first = runtime.new_session().await.expect("first session");
    runtime
        .rename_session("First thread")
        .await
        .expect("rename first");
    let first_id = first.session.id;
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    repository
        .append_message(&Message {
            id: Uuid::new_v4(),
            session_id: first_id,
            role: Role::User,
            parts: vec![MessagePart::Text {
                text: "First message".to_owned(),
            }],
            created_at: 1_700_000_000_000,
        })
        .expect("append first message");
    let workspace_key = runtime.bootstrap().await.expect("bootstrap").workspace_path;
    drop(repository);

    // Active = second; deleting it activates the newest remaining thread (first).
    let second = runtime.new_session().await.expect("second session");
    runtime
        .rename_session("Second thread")
        .await
        .expect("rename second");
    let second_id = second.session.id;
    let after_active = runtime
        .delete_session(&second_id.to_string())
        .await
        .expect("delete active session");
    assert_eq!(
        after_active.session.as_ref().map(|session| session.id),
        Some(first_id),
        "newest remaining top-level session becomes active"
    );
    assert_eq!(after_active.sessions.len(), 1);
    assert_eq!(after_active.sessions[0].id, first_id);
    assert_eq!(
        after_active.messages.len(),
        1,
        "replacement transcript is loaded"
    );
    assert!(!after_active.busy);
    assert_eq!(
        after_active
            .session
            .as_ref()
            .map(|session| session.title.as_str()),
        Some("First thread")
    );

    // Non-active delete keeps the active session intact.
    let third = runtime.new_session().await.expect("third session");
    runtime
        .rename_session("Third thread")
        .await
        .expect("rename third");
    let third_id = third.session.id;
    let after_non_active = runtime
        .delete_session(&first_id.to_string())
        .await
        .expect("delete non-active session");
    assert_eq!(
        after_non_active.session.as_ref().map(|session| session.id),
        Some(third_id)
    );
    assert_eq!(after_non_active.sessions.len(), 1);
    assert_eq!(after_non_active.messages.len(), 0);
    assert!(runtime
        .bootstrap()
        .await
        .expect("bootstrap")
        .sessions
        .iter()
        .all(|session| session.id != first_id));

    // Unknown, malformed and cross-workspace ids are clean errors; a foreign
    // session row is never deleted.
    let unknown = runtime
        .delete_session(&Uuid::new_v4().to_string())
        .await
        .expect_err("unknown session");
    assert!(unknown.contains("was not found"), "{unknown}");
    let malformed = runtime.delete_session("nope").await.expect_err("malformed");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    let foreign = repository
        .create_session(
            &opencode_storage::repository::NewSession::new("/somewhere/else", TEST_MODEL)
                .with_title("Foreign thread"),
        )
        .expect("foreign session");
    drop(repository);
    let rejected = runtime
        .delete_session(&foreign.id.to_string())
        .await
        .expect_err("cross-workspace delete");
    assert!(
        rejected.contains("belongs to a different workspace"),
        "{rejected}"
    );
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    assert!(
        repository
            .get_session(foreign.id)
            .expect("get foreign")
            .is_some(),
        "foreign-workspace session must not be deleted"
    );
    drop(repository);
    assert_eq!(
        runtime
            .bootstrap()
            .await
            .expect("still third")
            .session
            .as_ref()
            .map(|s| s.id),
        Some(third_id)
    );

    // Deleting the last active session returns the clean new-thread state.
    let empty = runtime
        .delete_session(&third_id.to_string())
        .await
        .expect("delete last session");
    assert!(
        empty.session.is_none(),
        "clean new-thread state: no active session"
    );
    assert!(empty.sessions.is_empty());
    assert!(empty.messages.is_empty());
    assert!(!empty.busy);
    assert_eq!(empty.workspace_path, workspace_key);

    // A fresh session can be created afterwards (normal new-thread flow).
    let fresh = runtime.new_session().await.expect("fresh after empty");
    assert_eq!(fresh.model_id, TEST_MODEL);
    assert_eq!(fresh.mode, AgentMode::Build);
    let fresh_id = fresh.session.id;

    // Deleting a parent cascades to the active subagent child; the same
    // fallback then activates the newest remaining top-level thread.
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    let parent = repository
        .create_session(
            &opencode_storage::repository::NewSession::new(workspace_key.as_str(), TEST_MODEL)
                .with_title("Parent thread"),
        )
        .expect("parent");
    let child = repository
        .create_session(
            &opencode_storage::repository::NewSession::new(workspace_key.as_str(), TEST_MODEL)
                .with_title("Child thread")
                .with_parent_id(parent.id),
        )
        .expect("child");
    drop(repository);
    runtime
        .load_session(&child.id.to_string())
        .await
        .expect("activate child");
    let after_cascade = runtime
        .delete_session(&parent.id.to_string())
        .await
        .expect("delete parent of active child");
    assert_eq!(
        after_cascade.session.as_ref().map(|session| session.id),
        Some(fresh_id),
        "active child cascaded away → newest remaining top-level thread is activated"
    );
    assert_eq!(after_cascade.sessions.len(), 1);
    assert!(after_cascade
        .sessions
        .iter()
        .all(|session| session.id != parent.id && session.id != child.id));
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    assert!(repository
        .get_session(child.id)
        .expect("get child")
        .is_none());
    drop(repository);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_idle_session_allowed_while_running_turn_runs_and_running_target_is_refused() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow reply"),
        Duration::from_millis(1500),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let keep = runtime.new_session().await.expect("keep session");
    runtime
        .rename_session("Keep thread")
        .await
        .expect("rename keep");
    let keep_id = keep.session.id;
    let doomed = runtime.new_session().await.expect("doomed session");
    runtime
        .rename_session("Doomed thread")
        .await
        .expect("rename doomed");
    let doomed_id = doomed.session.id;
    let accepted = runtime
        .send_prompt("slow prompt on doomed session")
        .await
        .expect("start slow turn");
    assert_eq!(accepted.session_id, doomed_id);
    tokio::time::sleep(Duration::from_millis(60)).await;

    // T70: deleting an **idle** non-active session is allowed even while the
    // displayed session's turn runs; that turn keeps running untouched.
    let after_keep_delete = runtime
        .delete_session(&keep_id.to_string())
        .await
        .expect("deleting an idle non-active session is allowed while another session runs");
    assert!(after_keep_delete.busy, "doomed's turn keeps running");
    assert_eq!(
        after_keep_delete.running_session_ids,
        vec![doomed_id.to_string()]
    );
    assert_eq!(
        after_keep_delete.session.as_ref().map(|session| session.id),
        Some(doomed_id)
    );
    assert_eq!(after_keep_delete.sessions.len(), 1);
    let repository = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .expect("repo check");
    assert!(repository.get_session(keep_id).expect("get keep").is_none());
    assert!(repository
        .get_session(doomed_id)
        .expect("get doomed")
        .is_some());
    drop(repository);

    // Put the running turn in the background by creating a new displayed
    // session; deleting the running (non-active) target is refused without
    // cancelling it or touching the displayed session.
    let fresh = runtime
        .new_session()
        .await
        .expect("new displayed session while doomed runs");
    assert!(!fresh.busy);
    assert_eq!(fresh.running_session_ids, vec![doomed_id.to_string()]);
    let refused = runtime
        .delete_session(&doomed_id.to_string())
        .await
        .expect_err("deleting a running non-active session must be refused");
    assert_eq!(
        refused,
        "Turn is running in this session. Stop it first, then delete."
    );
    let still = runtime.bootstrap().await.expect("still running");
    assert!(!still.busy, "displayed fresh session is idle");
    assert_eq!(still.running_session_ids, vec![doomed_id.to_string()]);
    assert_eq!(still.sessions.len(), 2);
    assert_eq!(
        still.session.as_ref().map(|session| session.id),
        Some(fresh.session.id)
    );

    // Switching to the running session and deleting it cancels/awaits its turn
    // (the historical active-delete semantics) and activates the remaining one.
    runtime
        .load_session(&doomed_id.to_string())
        .await
        .expect("display doomed while it runs");
    let after = runtime
        .delete_session(&doomed_id.to_string())
        .await
        .expect("delete active busy session");
    assert!(!after.busy, "busy turn was cancelled and awaited");
    assert!(after.running_session_ids.is_empty());
    assert_eq!(
        after.session.as_ref().map(|session| session.id),
        Some(fresh.session.id),
        "remaining thread becomes active"
    );
    assert_eq!(after.sessions.len(), 1);
    assert_eq!(after.sessions[0].id, fresh.session.id);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_relative_path_resolves_workspace_files_and_rejects_escapes() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let root = fixture.workspace.clone();
    std::fs::create_dir_all(root.join("src/nested")).expect("create nested dir");
    std::fs::write(root.join("src/nested/app.rs"), "fn main() {}").expect("write inside file");
    std::fs::write(root.join("README.md"), "# demo").expect("write root file");
    let nested = root.join("src/nested/app.rs");

    assert_eq!(
        runtime
            .workspace_relative_path(nested.to_str().expect("nested path"))
            .await
            .expect("absolute inside path"),
        "src/nested/app.rs"
    );
    assert_eq!(
        runtime
            .workspace_relative_path("src/nested/app.rs")
            .await
            .expect("workspace-relative path"),
        "src/nested/app.rs"
    );
    assert_eq!(
        runtime
            .workspace_relative_path(root.join("README.md").to_str().expect("root file"))
            .await
            .expect("root file"),
        "README.md"
    );
    // No file or directory is created/modified by the helper.
    assert!(root.join("src/nested/app.rs").exists());

    let outside_dir = TempDir::new().expect("outside temp dir");
    let outside_file = outside_dir.path().join("secret.txt");
    std::fs::write(&outside_file, "outside").expect("write outside file");
    let outside = runtime
        .workspace_relative_path(outside_file.to_str().expect("outside path"))
        .await
        .expect_err("outside workspace");
    assert!(outside.contains("outside the workspace"), "{outside}");
    let missing = runtime
        .workspace_relative_path(root.join("src/nope.rs").to_str().expect("missing path"))
        .await
        .expect_err("missing file");
    assert!(missing.contains("was not found"), "{missing}");
    let folder = runtime
        .workspace_relative_path(root.to_str().expect("root path"))
        .await
        .expect_err("workspace folder itself");
    assert!(
        folder.contains("not the workspace folder itself"),
        "{folder}"
    );
    let empty = runtime
        .workspace_relative_path("   ")
        .await
        .expect_err("empty path");
    assert!(empty.contains("Choose a file to attach first."), "{empty}");

    #[cfg(unix)]
    {
        // A symlink inside the workspace pointing outside must be rejected after
        // canonicalization (containment is not lexical).
        let link = root.join("escape.txt");
        std::os::unix::fs::symlink(&outside_file, &link).expect("create symlink");
        let escaped = runtime
            .workspace_relative_path(link.to_str().expect("link path"))
            .await
            .expect_err("symlink escape");
        assert!(escaped.contains("outside the workspace"), "{escaped}");
    }

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Settings: permissions + MCP overview (T6.3)
// ---------------------------------------------------------------------------

fn seed_settings_global_config(fixture: &WorkspaceFixture) {
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config has a parent"),
    )
    .expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        r#"reasoning_effort = "high"
compaction_threshold = 0.70
future_key = "keep-me"

[permissions]
read = "allow"
edit = "allow"
shell = "ask"

[permissions.glob]
"**/*.rs" = "deny"

[mcp.servers.demo]
transport = "stdio"
command = "demo-mcp"
args = ["--stdio", "--verbose"]
env = { DEMO_SECRET = "super-secret-env-value" }
enabled = false

[mcp.servers.remote]
transport = "streamable_http"
url = "https://mcp.example.test/sse"
headers = { Authorization = "Bearer super-secret-header-token" }
enabled = true
"#,
    )
    .expect("seed global config");
    // Project config: narrows global edit (allow → ask) and adds a project MCP
    // server that must never be listed or auto-spawned.
    let project =
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config");
    std::fs::write(
        &fixture.paths.project_config,
        format!(
            "{project}\n[permissions]\nedit = \"ask\"\n\n[mcp.servers.project_only]\ntransport = \"stdio\"\ncommand = \"project-mcp\"\n"
        ),
    )
    .expect("append project config");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_overview_reports_global_permissions_and_mcp_without_secrets_or_project_entries_and_set_permission_preserves_state(
) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    seed_settings_global_config(&fixture);
    let (runtime, _sink) = start_runtime(&fixture).await;

    let overview = runtime
        .settings_overview()
        .await
        .expect("settings overview");
    assert!(
        overview.config_path.ends_with("config.toml"),
        "{}",
        overview.config_path
    );
    assert_eq!(
        overview.title_model, None,
        "missing title_model is Automatic"
    );
    assert_eq!(
        overview.subagent_model, None,
        "missing [agents.explore] model is Automatic"
    );
    assert_eq!(
        overview.general_model, None,
        "missing [agents.general] model is Automatic"
    );
    assert_eq!(
        overview
            .permissions
            .iter()
            .map(|row| row.action.as_str())
            .collect::<Vec<_>>(),
        vec!["read", "edit", "glob", "grep", "shell", "webfetch", "subagent", "mcp", "browser"]
    );
    let by_action = |action: &str| {
        overview
            .permissions
            .iter()
            .find(|row| row.action == action)
            .expect("permission row")
    };
    assert_eq!(by_action("read").effect, "allow");
    assert!(!by_action("read").has_pattern_rules);
    assert!(
        by_action("read").rules.is_empty(),
        "string shorthand has no explicit pattern rules"
    );
    assert_eq!(
        by_action("edit").effect,
        "allow",
        "overview reports the global setting, not the narrowed project rule"
    );
    assert!(!by_action("edit").has_pattern_rules);
    assert!(by_action("edit").rules.is_empty());
    let glob = by_action("glob");
    assert_eq!(
        glob.effect, "deny",
        "uniform pattern table reports its effect"
    );
    assert!(glob.has_pattern_rules);
    assert_eq!(glob.pattern_count, 1);
    assert_eq!(
        glob.rules,
        vec![PermissionPatternDto {
            action: "glob".to_owned(),
            pattern: "**/*.rs".to_owned(),
            effect: "deny".to_owned(),
        }],
        "overview exposes actual global pattern rules in engine order"
    );
    for action in ["grep", "shell", "webfetch", "subagent", "mcp"] {
        assert_eq!(
            by_action(action).effect,
            "ask",
            "missing global rule → engine fallback ask"
        );
        assert!(!by_action(action).has_pattern_rules);
    }
    // MCP: global servers only, sorted, normalized transport, no project entry.
    assert_eq!(overview.mcp_servers.len(), 2);
    assert_eq!(overview.mcp_servers[0].name, "demo");
    assert_eq!(overview.mcp_servers[0].transport, "stdio");
    assert_eq!(
        overview.mcp_servers[0].summary,
        "demo-mcp --stdio --verbose"
    );
    assert_eq!(overview.mcp_servers[0].command, "demo-mcp");
    assert_eq!(overview.mcp_servers[0].args, vec!["--stdio", "--verbose"]);
    assert!(overview.mcp_servers[0].url.is_empty());
    assert_eq!(overview.mcp_servers[0].env_keys, vec!["DEMO_SECRET"]);
    assert!(overview.mcp_servers[0].header_keys.is_empty());
    assert!(!overview.mcp_servers[0].enabled);
    assert_eq!(overview.mcp_servers[1].name, "remote");
    assert_eq!(overview.mcp_servers[1].transport, "http");
    assert_eq!(
        overview.mcp_servers[1].summary,
        "https://mcp.example.test/sse"
    );
    assert_eq!(overview.mcp_servers[1].url, "https://mcp.example.test/sse");
    assert!(overview.mcp_servers[1].command.is_empty());
    assert!(overview.mcp_servers[1].env_keys.is_empty());
    assert_eq!(overview.mcp_servers[1].header_keys, vec!["Authorization"]);
    assert!(overview.mcp_servers[1].enabled);
    assert!(overview
        .mcp_servers
        .iter()
        .all(|server| server.name != "project_only"));
    let wire = serde_json::to_string(&overview).expect("serialize overview");
    for secret in [
        "super-secret-env-value",
        "super-secret-header-token",
        "project-mcp",
    ] {
        assert!(!wire.contains(secret), "overview leaked `{secret}`: {wire}");
    }
    // Key *names* (not values) are returned so the edit form can leave a stored
    // secret blank to keep it; the values above are still absent.
    assert!(wire.contains("DEMO_SECRET"));
    assert!(wire.contains("Authorization"));

    // Create state that set_permission must preserve.
    let created = runtime.new_session().await.expect("session");
    let session_id = created.session.id;
    runtime
        .rename_session("Settings session")
        .await
        .expect("rename");
    let repo = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .expect("repo");
    repo.append_message(&Message {
        id: Uuid::new_v4(),
        session_id,
        role: Role::User,
        parts: vec![MessagePart::Text {
            text: "Keep this transcript".to_owned(),
        }],
        created_at: 1_700_000_000_000,
    })
    .expect("append message");
    drop(repo);
    let before = runtime.bootstrap().await.expect("bootstrap before");
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config before");

    // "edit" is already globally allow with no pattern rules → no-op overview.
    let noop = runtime
        .set_permission("edit", "allow")
        .await
        .expect("no-op edit allow");
    assert_eq!(
        noop.permissions
            .iter()
            .find(|r| r.action == "edit")
            .map(|r| r.effect.as_str()),
        Some("allow")
    );

    // Replace the global edit rule with deny; preserve session/transcript/model/mode
    // and every unrelated global/project key.
    let updated = runtime
        .set_permission("edit", "deny")
        .await
        .expect("set edit deny");
    assert_eq!(
        updated
            .permissions
            .iter()
            .find(|r| r.action == "edit")
            .map(|r| r.effect.as_str()),
        Some("deny")
    );
    assert_eq!(
        updated
            .permissions
            .iter()
            .find(|r| r.action == "read")
            .map(|r| r.effect.as_str()),
        Some("allow")
    );
    assert_eq!(
        updated
            .permissions
            .iter()
            .find(|r| r.action == "glob")
            .map(|r| r.effect.as_str()),
        Some("deny")
    );
    assert_eq!(updated.mcp_servers.len(), 2, "MCP servers preserved");
    let after = runtime.bootstrap().await.expect("bootstrap after");
    assert_eq!(
        after.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(
        after.session.as_ref().map(|session| session.title.as_str()),
        Some("Settings session")
    );
    assert_eq!(after.messages.len(), 1);
    assert_eq!(after.messages[0].parts.len(), 1);
    assert_eq!(after.model_id, before.model_id);
    assert_eq!(after.mode, before.mode);
    assert_eq!(after.reasoning_effort, before.reasoning_effort);
    assert!(!after.busy);

    let config_path = &fixture.paths.global_config;
    let raw: toml::Table =
        toml::from_str(&std::fs::read_to_string(config_path).expect("read config"))
            .expect("parse config");
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high"),
        "reasoning_effort preserved"
    );
    assert_eq!(
        raw.get("compaction_threshold")
            .and_then(toml::Value::as_float),
        Some(0.70)
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    let permissions = raw
        .get("permissions")
        .and_then(toml::Value::as_table)
        .expect("permissions");
    assert_eq!(
        permissions.get("edit").and_then(toml::Value::as_str),
        Some("deny")
    );
    assert_eq!(
        permissions.get("read").and_then(toml::Value::as_str),
        Some("allow")
    );
    assert!(
        permissions
            .get("glob")
            .and_then(toml::Value::as_table)
            .is_some(),
        "glob pattern table preserved"
    );
    let mcp = raw
        .get("mcp")
        .and_then(toml::Value::as_table)
        .expect("mcp preserved");
    assert!(mcp.get("servers").and_then(toml::Value::as_table).is_some());
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config after"),
        project_before,
        "set_permission must never touch project config"
    );

    // Project narrowing stays in the merged rules (global deny + project ask both
    // present; the project rule can only narrow, never widen).
    let merged = load_config(&fixture.paths).expect("merged config");
    assert!(merged.permissions.iter().any(|rule| {
        rule.scope == PermissionScope::Global
            && rule.action == PermissionAction::Edit
            && rule.effect == PermissionEffect::Deny
    }));
    assert!(merged.permissions.iter().any(|rule| {
        rule.scope == PermissionScope::Project
            && rule.action == PermissionAction::Edit
            && rule.effect == PermissionEffect::Ask
    }));

    // Clearing shell's absent rule to deny writes a single string entry.
    let shell = runtime
        .set_permission("shell", "deny")
        .await
        .expect("set shell deny");
    assert_eq!(
        shell
            .permissions
            .iter()
            .find(|r| r.action == "shell")
            .map(|r| r.effect.as_str()),
        Some("deny")
    );
    let after_shell = runtime.bootstrap().await.expect("bootstrap after shell");
    assert_eq!(
        after_shell.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(after_shell.messages.len(), 1);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_permission_changes_live_permission_decisions_and_refuses_busy_or_invalid_requests() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("allowed.txt", "allowed\n")),
        ScriptedTurn::new(text_turn("Allowed write done.")),
        ScriptedTurn::new(write_tool_turn("denied.txt", "denied\n")),
        ScriptedTurn::new(text_turn("Denied write done.")),
        ScriptedTurn::new(write_tool_turn("asked.txt", "asked\n")),
        ScriptedTurn::new(text_turn("Asked write done.")),
        ScriptedTurn::delayed(text_turn("slow reply"), Duration::from_millis(600)),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(fixture.paths.global_config.parent().expect("config parent"))
        .expect("config dir");
    std::fs::write(
        &fixture.paths.global_config,
        "[permissions]\nedit = \"ask\"\n",
    )
    .expect("seed permissions");
    let (runtime, sink) = start_runtime(&fixture).await;
    runtime.new_session().await.expect("new session");

    // 1) Allow: the write tool auto-runs, no permission prompt, file written.
    runtime
        .set_permission("edit", "allow")
        .await
        .expect("set edit allow");
    runtime
        .send_prompt("write allowed")
        .await
        .expect("send allow");
    let after_allow = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(
        fixture.workspace.join("allowed.txt").exists(),
        "Allow runs silently without prompting"
    );
    assert!(
        !sink
            .events()
            .iter()
            .any(|event| matches!(event, AgentEvent::PermissionRequested { .. })),
        "Allow must not raise a permission prompt"
    );
    let allowed_result = after_allow
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::ToolResult {
                output, is_error, ..
            } => Some((output.clone(), *is_error)),
            _ => None,
        })
        .expect("tool result for allowed write");
    assert!(
        !allowed_result.1,
        "allowed write result is not an error: {allowed_result:?}"
    );

    // 2) Deny: the write tool is blocked (no prompt, no file, error tool result).
    let before_deny = runtime.bootstrap().await.expect("bootstrap before deny");
    let deny_overview = runtime
        .set_permission("edit", "deny")
        .await
        .expect("set edit deny");
    assert_eq!(
        deny_overview
            .permissions
            .iter()
            .find(|r| r.action == "edit")
            .map(|r| r.effect.as_str()),
        Some("deny")
    );
    let after_set_deny = runtime.bootstrap().await.expect("bootstrap after set deny");
    assert_eq!(
        after_set_deny.session.as_ref().map(|s| s.id),
        before_deny.session.as_ref().map(|s| s.id),
        "active session preserved"
    );
    assert_eq!(
        after_set_deny.messages.len(),
        before_deny.messages.len(),
        "transcript preserved while changing rules"
    );
    let prompts_before_deny = sink
        .events()
        .iter()
        .filter(|event| matches!(event, AgentEvent::PermissionRequested { .. }))
        .count();
    runtime
        .send_prompt("write denied")
        .await
        .expect("send deny");
    let after_deny = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(
        !fixture.workspace.join("denied.txt").exists(),
        "Deny blocks the write; no file created"
    );
    let denied_result = after_deny
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::ToolResult {
                output, is_error, ..
            } => Some((output.clone(), *is_error)),
            _ => None,
        })
        .rfind(|(_, is_error)| *is_error)
        .expect("denied tool result");
    assert!(
        denied_result.0.to_lowercase().contains("denied")
            || denied_result.0.to_lowercase().contains("permission"),
        "clean denial: {denied_result:?}"
    );
    let prompts_after_deny = sink
        .events()
        .iter()
        .filter(|event| matches!(event, AgentEvent::PermissionRequested { .. }))
        .count();
    assert_eq!(
        prompts_after_deny, prompts_before_deny,
        "Deny must not raise a permission prompt"
    );

    // 3) Ask: a permission prompt is raised; answering Allow permits the write.
    runtime
        .set_permission("edit", "ask")
        .await
        .expect("set edit ask");
    runtime.send_prompt("write asked").await.expect("send ask");
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("Ask raises a permission prompt");
    let request = match requested {
        AgentEvent::PermissionRequested { request } => request,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(request.action, PermissionAction::Edit);
    let answered = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply allow");
    assert!(answered);
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(
        fixture.workspace.join("asked.txt").exists(),
        "answering Allow lets the write proceed"
    );

    // 4) Busy: changing permissions during a running turn is refused cleanly
    // (no cancellation, config untouched).
    runtime
        .send_prompt("slow turn")
        .await
        .expect("start slow turn");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let busy_error = runtime
        .set_permission("edit", "allow")
        .await
        .expect_err("busy permission change");
    assert!(
        busy_error.contains("while a turn is running"),
        "{busy_error}"
    );
    let raw: toml::Table =
        toml::from_str(&std::fs::read_to_string(&fixture.paths.global_config).expect("config"))
            .expect("parse");
    assert_eq!(
        raw.get("permissions")
            .and_then(toml::Value::as_table)
            .and_then(|p| p.get("edit"))
            .and_then(toml::Value::as_str),
        Some("ask"),
        "busy change leaves config untouched"
    );
    runtime.cancel_turn().await.expect("cancel slow turn");
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // 5) Validation errors are clean and do not touch the config.
    let bad_action = runtime
        .set_permission("plugin", "allow")
        .await
        .expect_err("bad action");
    assert!(
        bad_action.contains("unknown permission action"),
        "{bad_action}"
    );
    let bad_effect = runtime
        .set_permission("edit", "always")
        .await
        .expect_err("bad effect");
    assert!(
        bad_effect.contains("unknown permission effect"),
        "{bad_effect}"
    );
    let still_ask = runtime.settings_overview().await.expect("overview");
    assert_eq!(
        still_ask
            .permissions
            .iter()
            .find(|r| r.action == "edit")
            .map(|r| r.effect.as_str()),
        Some("ask")
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// MCP server management (T13): mock Streamable HTTP MCP endpoint + live apply
// ---------------------------------------------------------------------------

struct MockMcpHttp {
    addr: std::net::SocketAddr,
    methods: Arc<Mutex<Vec<String>>>,
    task: JoinHandle<()>,
}

impl MockMcpHttp {
    /// Minimal in-process Streamable HTTP MCP endpoint: initialize (with a
    /// session id), tools/list (`echo`), tools/call and DELETE. No external
    /// process and nothing beyond loopback.
    async fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock MCP listener");
        let addr = listener.local_addr().expect("mock MCP address");
        let methods: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn({
            let methods = Arc::clone(&methods);
            async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    if let Err(error) =
                        handle_mock_mcp_connection(stream, Arc::clone(&methods)).await
                    {
                        eprintln!("mock MCP connection error: {error}");
                    }
                }
            }
        });
        Self {
            addr,
            methods,
            task,
        }
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    fn recorded(&self) -> Vec<String> {
        self.methods
            .lock()
            .map(|methods| methods.clone())
            .unwrap_or_default()
    }

    fn count(&self, method: &str) -> usize {
        self.recorded()
            .iter()
            .filter(|entry| entry.as_str() == method)
            .count()
    }

    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

struct MockHttpRequest {
    method: String,
    body: Value,
}

async fn read_mock_http_request(
    stream: &mut TcpStream,
) -> std::io::Result<Option<MockHttpRequest>> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(None);
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            header_end = position + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_owned();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    let body: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    Ok(Some(MockHttpRequest { method, body }))
}

async fn write_mock_http(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    session: Option<&str>,
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    if !body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    if let Some(session) = session {
        head.push_str(&format!("Mcp-Session-Id: {session}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

async fn handle_mock_mcp_connection(
    mut stream: TcpStream,
    methods: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let Some(request) = read_mock_http_request(&mut stream).await? else {
        return Ok(());
    };
    let rpc_method = request
        .body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let recorded = if request.method == "DELETE" {
        "DELETE".to_owned()
    } else {
        rpc_method.clone()
    };
    if let Ok(mut methods) = methods.lock() {
        methods.push(recorded);
    }
    if request.method == "DELETE" {
        return write_mock_http(&mut stream, 204, "No Content", None, &[]).await;
    }
    let Some(id) = request.body.get("id").cloned() else {
        // Notifications (`notifications/initialized`) need no body.
        return write_mock_http(&mut stream, 202, "Accepted", None, &[]).await;
    };
    let (result, session) = match rpc_method.as_str() {
        "initialize" => (
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                "serverInfo": { "name": "mock-mcp", "version": "0.1.0" },
                "instructions": "Desktop demo MCP instructions.\nAlways cite the source.",
            }),
            Some("mock-session-1"),
        ),
        "prompts/list" => (
            json!({
                "prompts": [
                    {
                        "name": "review",
                        "title": "Code Review",
                        "description": "Review a topic with the desktop demo server",
                        "arguments": [
                            { "name": "topic", "description": "What to review", "required": true },
                            { "name": "style", "description": "short or long" }
                        ]
                    },
                    { "name": "ping", "description": "A prompt with no arguments" }
                ]
            }),
            None,
        ),
        "prompts/get" => {
            let params = request.body.get("params").cloned().unwrap_or(Value::Null);
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match name {
                "review" => (
                    json!({
                        "description": "Desktop review prompt result",
                        "messages": [
                            {
                                "role": "user",
                                "content": {
                                    "type": "text",
                                    "text": format!(
                                        "Review \"{}\" (style: {}) with the demo server.",
                                        args.get("topic").and_then(Value::as_str).unwrap_or(""),
                                        args.get("style").and_then(Value::as_str).unwrap_or("default")
                                    )
                                }
                            },
                            {
                                "role": "assistant",
                                "content": { "type": "text", "text": "Assistant checklist: be precise." }
                            },
                            {
                                "role": "user",
                                "content": { "type": "image", "mimeType": "image/png", "data": "QUJDRA==" }
                            }
                        ]
                    }),
                    None,
                ),
                "ping" => (
                    json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": "pong from demo" } }] }),
                    None,
                ),
                other => {
                    let response = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32602, "message": format!("unknown prompt: {other}") },
                    });
                    let body = serde_json::to_vec(&response).unwrap_or_default();
                    return write_mock_http(&mut stream, 200, "OK", None, &body).await;
                }
            }
        }
        "resources/list" => (
            json!({
                "resources": [
                    { "uri": "file:///notes.md", "name": "notes", "title": "Project Notes", "mimeType": "text/markdown" },
                    { "uri": "file:///blob.bin", "name": "blob", "mimeType": "application/octet-stream" }
                ]
            }),
            None,
        ),
        "resources/templates/list" => (
            json!({
                "resourceTemplates": [
                    { "uriTemplate": "file:///{name}", "name": "file template", "mimeType": "text/plain" }
                ]
            }),
            None,
        ),
        "resources/read" => {
            let params = request.body.get("params").cloned().unwrap_or(Value::Null);
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match uri {
                "file:///notes.md" => (
                    json!({ "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": "# Notes\nhello from demo" }] }),
                    None,
                ),
                "file:///blob.bin" => (
                    json!({ "contents": [{ "uri": uri, "mimeType": "application/octet-stream", "blob": "QUJDRA==" }] }),
                    None,
                ),
                other => {
                    let response = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32002, "message": format!("resource not found: {other}") },
                    });
                    let body = serde_json::to_vec(&response).unwrap_or_default();
                    return write_mock_http(&mut stream, 200, "OK", None, &body).await;
                }
            }
        }
        "tools/list" => (
            json!({
                "tools": [{
                    "name": "echo",
                    "description": "Echo a message.",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "text": { "type": "string" } },
                    },
                }],
            }),
            None,
        ),
        "tools/call" => {
            let text = request
                .body
                .get("params")
                .and_then(|params| params.get("arguments"))
                .and_then(|arguments| arguments.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            (
                json!({
                    "content": [{ "type": "text", "text": format!("echo: {text}") }],
                    "isError": false,
                }),
                None,
            )
        }
        other => {
            let response = json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("unknown method: {other}") },
            });
            let body = serde_json::to_vec(&response).unwrap_or_default();
            return write_mock_http(&mut stream, 200, "OK", None, &body).await;
        }
    };
    let response = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    let body = serde_json::to_vec(&response).unwrap_or_default();
    write_mock_http(&mut stream, 200, "OK", session, &body).await
}

fn mcp_http_input(
    name: &str,
    url: &str,
    headers: &[(&str, &str)],
    original_name: Option<&str>,
    enabled: bool,
) -> McpServerInput {
    McpServerInput {
        name: name.to_owned(),
        original_name: original_name.map(str::to_owned),
        transport: "http".to_owned(),
        command: String::new(),
        args: Vec::new(),
        url: url.to_owned(),
        env: Vec::new(),
        headers: headers
            .iter()
            .map(|(key, value)| McpKeyValueInput {
                key: (*key).to_owned(),
                value: (*value).to_owned(),
            })
            .collect(),
        remove_env_keys: Vec::new(),
        remove_header_keys: Vec::new(),
        enabled,
        cwd: None,
        oauth: None,
    }
}

fn mcp_servers_table(raw: &toml::Table) -> Option<&toml::Table> {
    raw.get("mcp")
        .and_then(toml::Value::as_table)
        .and_then(|mcp| mcp.get("servers"))
        .and_then(toml::Value::as_table)
}

fn mcp_header(raw: &toml::Table, server: &str, header: &str) -> Option<String> {
    mcp_servers_table(raw)
        .and_then(|servers| servers.get(server))
        .and_then(toml::Value::as_table)
        .and_then(|entry| entry.get("headers"))
        .and_then(toml::Value::as_table)
        .and_then(|headers| headers.get(header))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_server_management_persists_secrets_preserves_state_and_applies_live() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow reply"),
        Duration::from_millis(700),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config has a parent"),
    )
    .expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        r#"default_model = "test-model"
reasoning_effort = "high"
compaction_threshold = 0.6
future_key = "keep-me"

[permissions]
read = "allow"
edit = "ask"

[agents.build]
model = "test-model"
"#,
    )
    .expect("seed global config");
    // Add a project MCP entry + narrowing permission. Neither may ever be
    // loaded, listed or touched by MCP management.
    let project_base =
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config");
    std::fs::write(
        &fixture.paths.project_config,
        format!(
            "{project_base}\n[permissions]\nedit = \"deny\"\n\n[mcp.servers.project_only]\ntransport = \"stdio\"\ncommand = \"project-mcp\"\n"
        ),
    )
    .expect("append project config");
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config after seed");
    let (runtime, _sink) = start_runtime(&fixture).await;

    // Project MCP is never listed or loaded (no warning for project_only).
    let initial = runtime.bootstrap().await.expect("bootstrap initial");
    assert!(
        initial
            .warnings
            .iter()
            .all(|warning| !warning.contains("project_only") && !warning.contains("project-mcp")),
        "{:?}",
        initial.warnings
    );
    let overview = runtime.settings_overview().await.expect("overview");
    assert!(overview.mcp_servers.is_empty());

    // State preserved across MCP changes: session, transcript, model, mode, effort.
    let created = runtime.new_session().await.expect("session");
    let session_id = created.session.id;
    runtime.rename_session("MCP session").await.expect("rename");
    let repo = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .expect("repo");
    repo.append_message(&Message {
        id: Uuid::new_v4(),
        session_id,
        role: Role::User,
        parts: vec![MessagePart::Text {
            text: "Keep this transcript".to_owned(),
        }],
        created_at: 1_700_000_000_000,
    })
    .expect("append message");
    drop(repo);

    let mock_one = MockMcpHttp::start().await;
    let mock_two = MockMcpHttp::start().await;

    // Busy guard: every MCP mutation is refused cleanly while a turn runs; the
    // config is byte-identical and no MCP connection is attempted.
    runtime
        .send_prompt("slow turn")
        .await
        .expect("start slow turn");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let config_before_busy =
        std::fs::read_to_string(&fixture.paths.global_config).expect("config before busy");
    let busy_add = mcp_http_input(
        "live",
        &mock_one.url(),
        &[("Authorization", "Bearer live-secret")],
        None,
        true,
    );
    let busy_error = runtime
        .upsert_mcp_server(busy_add.clone())
        .await
        .expect_err("busy add");
    assert!(
        busy_error.contains("while a turn is running"),
        "{busy_error}"
    );
    let busy_error = runtime
        .delete_mcp_server("live")
        .await
        .expect_err("busy delete");
    assert!(
        busy_error.contains("while a turn is running"),
        "{busy_error}"
    );
    let busy_error = runtime
        .set_mcp_server_enabled("live", true)
        .await
        .expect_err("busy toggle");
    assert!(
        busy_error.contains("while a turn is running"),
        "{busy_error}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after busy"),
        config_before_busy,
        "busy refusal never writes the config"
    );
    assert_eq!(mock_one.count("initialize"), 0, "no connection while busy");
    runtime.cancel_turn().await.expect("cancel slow turn");
    let before = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let transcript_messages = before.messages.len();
    let config_before_add =
        std::fs::read_to_string(&fixture.paths.global_config).expect("config before add");

    // --- add: persist + connect live -----------------------------------------
    let overview = runtime
        .upsert_mcp_server(busy_add.clone())
        .await
        .expect("add live");
    assert_eq!(overview.mcp_servers.len(), 1);
    let live = &overview.mcp_servers[0];
    assert_eq!(live.name, "live");
    assert_eq!(live.transport, "http");
    assert_eq!(live.summary, mock_one.url());
    assert_eq!(live.url, mock_one.url());
    assert_eq!(live.header_keys, vec!["Authorization"]);
    assert!(live.env_keys.is_empty());
    assert!(live.enabled);
    let wire = serde_json::to_string(&overview).expect("serialize overview");
    assert!(
        !wire.contains("live-secret"),
        "header value must never be returned: {wire}"
    );
    assert!(
        wire.contains("Authorization"),
        "key name is exposed: {wire}"
    );
    assert_eq!(
        mock_one.count("initialize"),
        1,
        "new server connected on add"
    );
    assert!(mock_one.count("tools/list") >= 1);
    let tools = runtime.active_tool_names().await;
    assert!(
        tools.iter().any(|name| name == "live_echo"),
        "new MCP server's tool is live without restart: {tools:?}"
    );
    let raw = read_global_config(&fixture.paths.global_config).expect("config after add");
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high"),
        "reasoning_effort preserved"
    );
    assert_eq!(
        raw.get("compaction_threshold")
            .and_then(toml::Value::as_float),
        Some(0.6)
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me"),
        "unrelated keys preserved"
    );
    assert_eq!(
        mcp_header(&raw, "live", "Authorization").as_deref(),
        Some("Bearer live-secret"),
        "header value is stored in the global config"
    );
    let after_add = runtime.bootstrap().await.expect("bootstrap after add");
    assert_eq!(
        after_add.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(
        after_add
            .session
            .as_ref()
            .map(|session| session.title.as_str()),
        Some("MCP session")
    );
    assert_eq!(after_add.messages.len(), transcript_messages);
    assert_eq!(after_add.model_id, before.model_id);
    assert_eq!(after_add.mode, before.mode);
    assert_eq!(after_add.reasoning_effort, before.reasoning_effort);
    assert!(!after_add.busy);
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config"),
        project_before,
        "MCP management never touches project config"
    );

    // --- edit: blank header keeps the stored secret; URL switch reconnects ---
    let edit = mcp_http_input(
        "live",
        &mock_two.url(),
        &[("Authorization", ""), ("X-Trace", "trace-secret")],
        Some("live"),
        true,
    );
    let overview = runtime.upsert_mcp_server(edit).await.expect("edit live");
    let live = &overview.mcp_servers[0];
    assert_eq!(live.url, mock_two.url());
    assert_eq!(live.header_keys, vec!["Authorization", "X-Trace"]);
    let wire = serde_json::to_string(&overview).expect("serialize overview");
    assert!(
        !wire.contains("live-secret") && !wire.contains("trace-secret"),
        "no secret value returned: {wire}"
    );
    let raw = read_global_config(&fixture.paths.global_config).expect("config after edit");
    assert_eq!(
        mcp_header(&raw, "live", "Authorization").as_deref(),
        Some("Bearer live-secret"),
        "blank header value keeps the stored secret"
    );
    assert_eq!(
        mcp_header(&raw, "live", "X-Trace").as_deref(),
        Some("trace-secret")
    );
    assert_eq!(
        mock_one.count("DELETE"),
        1,
        "old runtime's MCP client shut down"
    );
    assert_eq!(mock_two.count("initialize"), 1, "edited URL connected live");
    assert!(runtime
        .active_tool_names()
        .await
        .iter()
        .any(|name| name == "live_echo"));

    // --- disable: tools disappear live, connection config stays intact ------
    let overview = runtime
        .set_mcp_server_enabled("live", false)
        .await
        .expect("disable live");
    assert!(!overview.mcp_servers[0].enabled);
    let raw = read_global_config(&fixture.paths.global_config).expect("config after disable");
    let entry = mcp_servers_table(&raw)
        .and_then(|servers| servers.get("live"))
        .and_then(toml::Value::as_table)
        .expect("live entry");
    assert_eq!(
        entry.get("enabled").and_then(toml::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        entry.get("url").and_then(toml::Value::as_str),
        Some(mock_two.url().as_str()),
        "disable keeps the URL"
    );
    assert_eq!(
        mcp_header(&raw, "live", "Authorization").as_deref(),
        Some("Bearer live-secret"),
        "disable keeps stored secrets"
    );
    assert_eq!(
        mock_two.count("DELETE"),
        1,
        "disabled server connection shut down"
    );
    let tools = runtime.active_tool_names().await;
    assert!(
        !tools.iter().any(|name| name == "live_echo"),
        "disabled server's tools disappear live: {tools:?}"
    );
    let after_disable = runtime.bootstrap().await.expect("bootstrap disabled");
    assert!(
        after_disable.warnings.is_empty(),
        "a disabled server is simply not connected (no warning): {:?}",
        after_disable.warnings
    );
    assert_eq!(
        after_disable.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(after_disable.messages.len(), transcript_messages);

    // --- enable: tools return live; already-enabled is a no-op (no reconnect) -
    let connects_before = mock_two.count("initialize");
    let overview = runtime
        .set_mcp_server_enabled("live", true)
        .await
        .expect("enable live");
    assert!(overview.mcp_servers[0].enabled);
    assert_eq!(
        mock_two.count("initialize"),
        connects_before + 1,
        "enable reconnects the server"
    );
    assert!(runtime
        .active_tool_names()
        .await
        .iter()
        .any(|name| name == "live_echo"));
    runtime
        .set_mcp_server_enabled("live", true)
        .await
        .expect("no-op enable");
    assert_eq!(
        mock_two.count("initialize"),
        connects_before + 1,
        "already-enabled toggle does not rebuild the runtime"
    );

    // --- remove only the target; other servers + keys stay --------------------
    let mock_third = MockMcpHttp::start().await;
    let overview = runtime
        .upsert_mcp_server(mcp_http_input("second", &mock_third.url(), &[], None, true))
        .await
        .expect("add second");
    assert_eq!(
        overview
            .mcp_servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        vec!["live", "second"]
    );
    assert_eq!(mock_third.count("initialize"), 1);
    let deletes_before = mock_two.count("DELETE");
    let overview = runtime
        .delete_mcp_server("live")
        .await
        .expect("delete live");
    assert_eq!(
        overview
            .mcp_servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        vec!["second"],
        "only the removed server disappears"
    );
    assert_eq!(
        mock_two.count("DELETE"),
        deletes_before + 1,
        "removed server's client shut down"
    );
    let raw = read_global_config(&fixture.paths.global_config).expect("config after remove");
    assert!(
        mcp_servers_table(&raw)
            .and_then(|servers| servers.get("live"))
            .is_none(),
        "removed server entry deleted"
    );
    assert!(
        mcp_servers_table(&raw)
            .and_then(|servers| servers.get("second"))
            .is_some(),
        "other server preserved"
    );
    let config_text =
        std::fs::read_to_string(&fixture.paths.global_config).expect("config text after remove");
    assert!(
        !config_text.contains("live-secret") && !config_text.contains("trace-secret"),
        "removing a server deletes its stored secrets: {config_text}"
    );
    let tools = runtime.active_tool_names().await;
    assert!(!tools.iter().any(|name| name == "live_echo"));
    assert!(tools.iter().any(|name| name == "second_echo"));
    let missing = runtime
        .delete_mcp_server("live")
        .await
        .expect_err("second delete");
    assert!(missing.contains("was not found"), "{missing}");

    // Removing the last server cleans up the empty [mcp] tables and leaves every
    // other key byte-for-byte equivalent to the original parsed config.
    let overview = runtime
        .delete_mcp_server("second")
        .await
        .expect("delete second");
    assert!(overview.mcp_servers.is_empty());
    let raw = read_global_config(&fixture.paths.global_config).expect("config after cleanup");
    assert!(raw.get("mcp").is_none(), "empty mcp tables cleaned up");
    let expected: toml::Table = toml::from_str(&config_before_add).expect("parse original config");
    assert_eq!(
        raw, expected,
        "every non-MCP key survives add/edit/toggle/remove unchanged"
    );

    // --- validation, collision and missing-server errors ----------------------
    let clean_before =
        std::fs::read_to_string(&fixture.paths.global_config).expect("config before errors");
    let bad_name = runtime
        .upsert_mcp_server(mcp_http_input("Bad Name", &mock_two.url(), &[], None, true))
        .await
        .expect_err("bad name");
    assert!(
        bad_name.contains("server name") || bad_name.contains("Server name"),
        "{bad_name}"
    );
    let bad_url = runtime
        .upsert_mcp_server(mcp_http_input(
            "ok",
            "ftp://mcp.example.test/mcp",
            &[],
            None,
            true,
        ))
        .await
        .expect_err("bad url");
    assert!(bad_url.contains("http://"), "{bad_url}");
    let missing_toggle = runtime
        .set_mcp_server_enabled("ghost", false)
        .await
        .expect_err("missing toggle");
    assert!(missing_toggle.contains("was not found"), "{missing_toggle}");
    let missing_delete = runtime
        .delete_mcp_server("ghost")
        .await
        .expect_err("missing delete");
    assert!(missing_delete.contains("was not found"), "{missing_delete}");
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after errors"),
        clean_before,
        "failed validation never writes the config"
    );

    // Add collisions are refused without overwriting the existing server.
    let mock_final = MockMcpHttp::start().await;
    runtime
        .upsert_mcp_server(mcp_http_input("live", &mock_final.url(), &[], None, true))
        .await
        .expect("re-add live");
    let collision = runtime
        .upsert_mcp_server(mcp_http_input("live", &mock_final.url(), &[], None, true))
        .await
        .expect_err("add collision");
    assert!(collision.contains("already exists"), "{collision}");
    assert_eq!(mock_final.count("initialize"), 1);
    runtime
        .delete_mcp_server("live")
        .await
        .expect("cleanup live");

    // --- failed rebuild restores the previous config and keeps the old runtime -
    let mut broken = read_global_config(&fixture.paths.global_config).expect("config");
    broken.insert(
        "reasoning_effort".to_owned(),
        toml::Value::String("bogus".to_owned()),
    );
    let broken_text = crate::setup::serialize_global_config(&broken).expect("serialize broken");
    std::fs::write(&fixture.paths.global_config, &broken_text).expect("write broken config");
    let doomed = mcp_http_input("doomed", &mock_final.url(), &[], None, true);
    let error = runtime
        .upsert_mcp_server(doomed)
        .await
        .expect_err("failed rebuild");
    assert!(
        error.contains("failed to apply the MCP server change"),
        "{error}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after rollback"),
        broken_text,
        "failed rebuild restores the previous config text"
    );
    let overview = runtime
        .settings_overview()
        .await
        .expect("overview after rollback");
    assert!(
        overview
            .mcp_servers
            .iter()
            .all(|server| server.name != "doomed"),
        "rolled-back server is not in the config"
    );
    let after_rollback = runtime.bootstrap().await.expect("old runtime still works");
    assert_eq!(
        after_rollback.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(after_rollback.messages.len(), transcript_messages);
    assert_eq!(after_rollback.model_id, before.model_id);
    assert!(!runtime
        .active_tool_names()
        .await
        .iter()
        .any(|name| name == "doomed_echo"));

    // --- malformed config is a clean error and is never overwritten -----------
    let malformed = "[mcp.servers.broken\n";
    std::fs::write(&fixture.paths.global_config, malformed).expect("write malformed config");
    let overview_error = runtime
        .settings_overview()
        .await
        .expect_err("malformed overview");
    assert!(
        overview_error.contains("could not be read"),
        "{overview_error}"
    );
    let add_error = runtime
        .upsert_mcp_server(mcp_http_input("ok", &mock_final.url(), &[], None, true))
        .await
        .expect_err("malformed add");
    assert!(add_error.contains("could not be read"), "{add_error}");
    let delete_error = runtime
        .delete_mcp_server("ok")
        .await
        .expect_err("malformed delete");
    assert!(delete_error.contains("could not be read"), "{delete_error}");
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("malformed config"),
        malformed,
        "malformed config is never overwritten"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config"),
        project_before,
        "MCP management never touches project config"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
    mock_one.stop().await;
    mock_two.stop().await;
    mock_third.stop().await;
    mock_final.stop().await;
}

// ---------------------------------------------------------------------------
// T57 — MCP prompts as composer slash commands, capabilities and instructions
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_prompts_composer_menu_invoke_capability_summary_and_instructions() {
    use std::collections::BTreeMap;

    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("Done with MCP.")),
        ScriptedTurn::new(text_turn("MCP title")),
        ScriptedTurn::new(text_turn("MCP title")),
        ScriptedTurn::new(text_turn("MCP title")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let mock = MockMcpHttp::start().await;
    let (runtime, _sink) = start_runtime(&fixture).await;

    // No MCP server: no fake prompt commands, empty mcp_prompts.
    let empty_menu = runtime.composer_menu().await.expect("menu before MCP");
    assert!(empty_menu.mcp_prompts.is_empty());

    let overview = runtime
        .upsert_mcp_server(mcp_http_input("demo", &mock.url(), &[], None, true))
        .await
        .expect("add demo MCP server");
    let live = overview
        .mcp_servers
        .iter()
        .find(|server| server.name == "demo")
        .expect("demo row");
    assert!(live.connected, "live MCP server should be connected");
    assert_eq!(live.tool_count, 1);
    assert_eq!(live.prompt_count, 2);
    assert_eq!(live.resource_count, 2);
    assert_eq!(live.resource_template_count, 1);
    assert!(live.has_instructions);
    assert!(
        !format!("{overview:?}").contains("Desktop demo MCP instructions"),
        "server instructions stay host-side and are never exposed in the overview"
    );

    // Composer menu exposes namespaced prompt commands with declared args/hints.
    let menu = runtime.composer_menu().await.expect("menu with MCP");
    let commands: Vec<&str> = menu
        .mcp_prompts
        .iter()
        .map(|prompt| prompt.command.as_str())
        .collect();
    assert_eq!(commands, vec!["demo:ping", "demo:review"]);
    let review = menu
        .mcp_prompts
        .iter()
        .find(|prompt| prompt.name == "review")
        .expect("review command");
    assert_eq!(review.server, "demo");
    assert_eq!(review.title.as_deref(), Some("Code Review"));
    assert_eq!(review.arguments.len(), 2);
    assert_eq!(review.hint.as_deref(), Some("<topic> [style]"));
    let ping = menu
        .mcp_prompts
        .iter()
        .find(|prompt| prompt.name == "ping")
        .expect("ping command");
    assert!(ping.arguments.is_empty());
    assert!(ping.hint.is_none());

    // Invocation: declared args -> prompts/get -> source-marked prompt text.
    let mut args = BTreeMap::new();
    args.insert("topic".to_owned(), "src/ui.tsx".to_owned());
    args.insert("style".to_owned(), "brief".to_owned());
    let before = mock.count("prompts/get");
    let result = runtime
        .invoke_mcp_prompt("demo", "review", args)
        .await
        .expect("invoke MCP prompt");
    assert_eq!(result.server, "demo");
    assert_eq!(result.name, "review");
    assert_eq!(result.title.as_deref(), Some("Code Review"));
    assert!(result.text.starts_with("MCP prompt · demo/review\n\n"));
    assert!(result
        .text
        .contains("Review \"src/ui.tsx\" (style: brief) with the demo server."));
    assert!(result
        .text
        .contains("Assistant: Assistant checklist: be precise."));
    assert!(result.text.contains("[image: image/png, 8 base64 chars]"));
    assert!(
        !result.text.contains("QUJDRA=="),
        "base64 payloads never become prompt text"
    );
    assert_eq!(result.messages.len(), 3);
    assert_eq!(result.messages[1].role, "assistant");
    assert!(!result.truncated);
    assert_eq!(mock.count("prompts/get"), before + 1);

    // Missing / unknown arguments are clean errors and never reach the server.
    let before = mock.count("prompts/get");
    let missing = runtime
        .invoke_mcp_prompt("demo", "review", BTreeMap::new())
        .await
        .expect_err("missing required args");
    assert!(
        missing.contains("missing required argument(s): topic"),
        "{missing}"
    );
    assert!(
        missing.contains("Usage: /demo:review <topic> [style]"),
        "{missing}"
    );
    let mut bad = BTreeMap::new();
    bad.insert("bogus".to_owned(), "x".to_owned());
    let unknown_arg = runtime
        .invoke_mcp_prompt("demo", "review", bad)
        .await
        .expect_err("unknown argument");
    assert!(
        unknown_arg.contains("unknown argument `bogus`"),
        "{unknown_arg}"
    );
    assert_eq!(
        mock.count("prompts/get"),
        before,
        "invalid arguments never reach the server"
    );
    let unknown_prompt = runtime
        .invoke_mcp_prompt("demo", "nope", BTreeMap::new())
        .await
        .expect_err("unknown prompt");
    assert!(
        unknown_prompt.contains("not offered by this server"),
        "{unknown_prompt}"
    );
    let unknown_server = runtime
        .invoke_mcp_prompt("ghost", "review", BTreeMap::new())
        .await
        .expect_err("unknown server");
    assert!(
        unknown_server.contains("is not connected"),
        "{unknown_server}"
    );

    // A turn with MCP connected: the provider request carries the server
    // instructions, the namespaced MCP tool and the read-only resource tools.
    runtime
        .send_prompt("Hello with MCP.")
        .await
        .expect("send prompt");
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = provider.requests();
    assert!(!requests.is_empty(), "provider was never called");
    let body: Value = serde_json::from_str(&requests[0]).expect("provider request JSON");
    let system = body
        .get("system")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    assert!(
        system.contains("## MCP server: demo"),
        "provider system prompt lacks MCP section: {system}"
    );
    assert!(system.contains("Desktop demo MCP instructions."));
    let tool_names: Vec<&str> = body
        .get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    for expected in ["demo_echo", "list_mcp_resources", "read_mcp_resource"] {
        assert!(
            tool_names.contains(&expected),
            "provider request lacks `{expected}`: {tool_names:?}"
        );
    }
    let exposed = runtime.active_tool_names().await;
    assert!(exposed.iter().any(|name| name == "list_mcp_resources"));
    assert!(exposed.iter().any(|name| name == "read_mcp_resource"));

    runtime.shutdown().await;
    mock.stop().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composer_menu_and_invoke_mcp_prompt_ipc_round_trip() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let mock = MockMcpHttp::start().await;

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Before any MCP server: mcp_prompts is an empty array; built-ins unchanged.
    let menu = invoke_ipc(&webview, "get_composer_menu", json!({})).expect("menu IPC");
    assert_eq!(menu["mcp_prompts"], json!([]));
    assert_eq!(menu["commands"][0]["name"], "plan");
    assert_eq!(menu["commands"][0]["builtin"], true);

    runtime
        .upsert_mcp_server(mcp_http_input("demo", &mock.url(), &[], None, true))
        .await
        .expect("connect mock MCP");

    let menu = invoke_ipc(&webview, "get_composer_menu", json!({})).expect("menu IPC with MCP");
    let prompts = menu["mcp_prompts"].as_array().expect("mcp_prompts array");
    assert_eq!(prompts.len(), 2);
    let review = prompts
        .iter()
        .find(|prompt| prompt["name"] == "review")
        .expect("review prompt row");
    assert_eq!(review["command"], "demo:review");
    assert_eq!(review["server"], "demo");
    assert_eq!(review["title"], "Code Review");
    assert_eq!(review["hint"], "<topic> [style]");
    assert_eq!(
        review["arguments"][0],
        json!({"name": "topic", "description": "What to review", "required": true})
    );
    assert_eq!(
        review["arguments"][1],
        json!({"name": "style", "description": "short or long", "required": false})
    );

    let invoked = invoke_ipc(
        &webview,
        "invoke_mcp_prompt",
        json!({"server": "demo", "prompt": "review", "arguments": {"topic": "ipc topic"}}),
    )
    .expect("invoke_mcp_prompt IPC");
    assert_eq!(invoked["server"], "demo");
    assert_eq!(invoked["name"], "review");
    assert_eq!(invoked["title"], "Code Review");
    let text = invoked["text"].as_str().expect("prompt text");
    assert!(text.starts_with("MCP prompt · demo/review\n\n"), "{text}");
    assert!(
        text.contains("Review \"ipc topic\" (style: default) with the demo server."),
        "{text}"
    );
    assert!(text.contains("Assistant: Assistant checklist: be precise."));
    assert_eq!(invoked["truncated"], false);
    assert_eq!(invoked["messages"].as_array().map(Vec::len), Some(3));

    let missing = invoke_ipc(
        &webview,
        "invoke_mcp_prompt",
        json!({"server": "demo", "prompt": "review", "arguments": {}}),
    )
    .expect_err("missing required args IPC");
    let message = missing.as_str().expect("error string");
    assert!(
        message.contains("missing required argument(s): topic"),
        "{message}"
    );
    assert!(
        message.contains("Usage: /demo:review <topic> [style]"),
        "{message}"
    );
    let ghost = invoke_ipc(
        &webview,
        "invoke_mcp_prompt",
        json!({"server": "ghost", "prompt": "review", "arguments": {}}),
    )
    .expect_err("unknown server IPC");
    assert!(ghost
        .as_str()
        .expect("error string")
        .contains("is not connected"));

    runtime.shutdown().await;
    mock.stop().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Undo + shutdown
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_snapshot_restores_the_workspace_and_reports_restored_files() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("note.txt", "after\n")),
        ScriptedTurn::new(text_turn("Done editing.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("note.txt", "before\n");
    let (runtime, sink) = start_runtime(&fixture).await;

    let accepted = runtime
        .send_prompt("update note.txt")
        .await
        .expect("prompt accepted");
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("permission requested");
    let request_id = match requested {
        AgentEvent::PermissionRequested { request } => request.id,
        other => panic!("unexpected event: {other:?}"),
    };
    assert!(runtime
        .reply_permission(&request_id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply accepted"));
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("note.txt"), "after\n");

    let undo = runtime
        .undo_snapshot(None)
        .await
        .expect("undo latest snapshot of active session");
    assert_eq!(undo.session_id, accepted.session_id);
    assert_eq!(undo.restored_files, vec!["note.txt".to_owned()]);
    assert_eq!(fixture.read_workspace_file("note.txt"), "before\n");
    assert!(
        !fixture.workspace.join(".git").exists(),
        "undo must never create or touch the workspace .git"
    );

    // Restoring keeps the snapshot row, so undoing again restores the same
    // latest snapshot (idempotent restore).
    let second = runtime
        .undo_snapshot(None)
        .await
        .expect("restoring keeps the snapshot row");
    assert_eq!(second.session_id, accepted.session_id);
    assert_eq!(second.restored_files, vec!["note.txt".to_owned()]);
    assert_eq!(fixture.read_workspace_file("note.txt"), "before\n");

    // A session without any recorded snapshot yields a clean error.
    runtime.new_session().await.expect("fresh session");
    let no_snapshot = runtime
        .undo_snapshot(None)
        .await
        .expect_err("fresh session has no snapshot");
    assert!(
        no_snapshot.contains("nothing to undo for this session"),
        "{no_snapshot}"
    );

    // Explicit session ids work; unknown/foreign/malformed ids fail cleanly.
    let explicit = runtime
        .undo_snapshot(Some(&accepted.session_id.to_string()))
        .await
        .expect("explicit session undo still restores the latest snapshot");
    assert_eq!(explicit.session_id, accepted.session_id);
    let malformed = runtime
        .undo_snapshot(Some("not-a-uuid"))
        .await
        .expect_err("malformed session id");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    let unknown = runtime
        .undo_snapshot(Some(&Uuid::new_v4().to_string()))
        .await
        .expect_err("unknown session id");
    assert!(unknown.contains("was not found"), "{unknown}");

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_session_reports_changes_against_the_earliest_snapshot_and_is_guarded() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("note.txt", "after\n")),
        ScriptedTurn::new(text_turn("Done editing.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("note.txt", "before\n");
    fixture.write_workspace_file("untouched.txt", "untouched\n");
    let (runtime, sink) = start_runtime(&fixture).await;

    let accepted = runtime
        .send_prompt("update note.txt")
        .await
        .expect("prompt accepted");
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("permission requested");
    let request_id = match requested {
        AgentEvent::PermissionRequested { request } => request.id,
        other => panic!("unexpected event: {other:?}"),
    };
    assert!(runtime
        .reply_permission(&request_id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply accepted"));
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("note.txt"), "after\n");

    // Omitted id reviews the active session: the write tool's pre-edit snapshot
    // is the baseline, the worktree holds the post-edit bytes, and only the
    // session's recorded path appears.
    let review = runtime
        .review_session(None)
        .await
        .expect("review the active session");
    assert_eq!(review.session_id, accepted.session_id);
    let baseline = review.baseline.as_ref().expect("baseline metadata");
    assert!(
        baseline.snapshots >= 1,
        "expected at least one snapshot row"
    );
    assert_eq!(review.files.len(), 1, "files: {:?}", review.files);
    let file = &review.files[0];
    assert_eq!(file.path, "note.txt");
    assert_eq!(
        file.status,
        opencode_storage::review::ReviewFileStatus::Modified
    );
    assert_eq!((file.additions, file.deletions), (1, 1));
    assert!(file.diff.contains("-before"), "diff: {}", file.diff);
    assert!(file.diff.contains("+after"), "diff: {}", file.diff);
    assert!(!file.binary && !file.truncated);
    assert_eq!(
        (
            review.totals.files,
            review.totals.additions,
            review.totals.deletions,
            review.totals.truncated,
        ),
        (1, 1, 1, false)
    );
    // Review is read-only: the workspace file, untouched neighbour and absence
    // of a user `.git` are unchanged.
    assert_eq!(fixture.read_workspace_file("note.txt"), "after\n");
    assert_eq!(fixture.read_workspace_file("untouched.txt"), "untouched\n");
    assert!(!fixture.workspace.join(".git").exists());

    // Explicit session ids work while another session is active.
    let explicit = runtime
        .review_session(Some(&accepted.session_id.to_string()))
        .await
        .expect("explicit review still works");
    assert_eq!(explicit.files.len(), 1);

    // A fresh session with no snapshots resolves to an empty, clean review.
    runtime.new_session().await.expect("fresh session");
    let fresh = runtime
        .review_session(None)
        .await
        .expect("fresh session review");
    assert!(fresh.files.is_empty());
    assert!(fresh.baseline.is_none());
    assert_eq!(fresh.totals.files, 0);
    assert!(!fresh.totals.truncated);

    // Malformed, unknown and cross-workspace ids are clean errors.
    let malformed = runtime
        .review_session(Some("not-a-uuid"))
        .await
        .expect_err("malformed session id");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    let unknown = runtime
        .review_session(Some(&Uuid::new_v4().to_string()))
        .await
        .expect_err("unknown session id");
    assert!(unknown.contains("was not found"), "{unknown}");
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    let foreign = repository
        .create_session(
            &opencode_storage::repository::NewSession::new("/somewhere/else", TEST_MODEL)
                .with_title("Foreign review"),
        )
        .expect("foreign session");
    drop(repository);
    let rejected = runtime
        .review_session(Some(&foreign.id.to_string()))
        .await
        .expect_err("cross-workspace review");
    assert!(
        rejected.contains("belongs to a different workspace"),
        "{rejected}"
    );

    runtime.shutdown().await;
    let gone = runtime
        .review_session(None)
        .await
        .expect_err("runtime is gone");
    assert!(gone.contains("shut down"), "{gone}");
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_session_ipc_command_is_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("ipc-review.txt", "after\n")),
        ScriptedTurn::new(text_turn("Done editing.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("ipc-review.txt", "before\n");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = Arc::new(AppRuntime::start(fixture.options(), event_sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Produce a real snapshot + worktree edit through a write-tool turn.
    let accepted = runtime
        .send_prompt("update ipc-review.txt")
        .await
        .expect("prompt accepted");
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("permission requested");
    let request_id = match requested {
        AgentEvent::PermissionRequested { request } => request.id,
        other => panic!("unexpected event: {other:?}"),
    };
    assert!(runtime
        .reply_permission(&request_id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply accepted"));
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // `review_session` takes `{ sessionId }`, returns snake_case DTO fields and
    // is registered in the invoke handler.
    let wire = invoke_ipc(&webview, "review_session", json!({"sessionId": null}))
        .expect("review_session IPC ok");
    assert_eq!(wire["session_id"], accepted.session_id.to_string());
    let baseline = wire["baseline"].as_object().expect("baseline object");
    assert!(baseline["snapshot_id"].is_string());
    assert!(baseline["created_at"].is_i64());
    assert!(baseline["snapshots"].as_u64().expect("snapshots") >= 1);
    let files = wire["files"].as_array().expect("files array");
    assert_eq!(files.len(), 1);
    let file = &files[0];
    assert_eq!(file["path"], "ipc-review.txt");
    assert_eq!(file["status"], "modified");
    assert_eq!(file["additions"], 1);
    assert_eq!(file["deletions"], 1);
    assert!(file["diff"].as_str().expect("diff text").contains("+after"));
    assert_eq!(file["binary"], false);
    assert_eq!(file["truncated"], false);
    assert_eq!(
        wire["totals"],
        json!({"files": 1, "additions": 1, "deletions": 1, "truncated": false})
    );

    // Explicit id form.
    let explicit = invoke_ipc(
        &webview,
        "review_session",
        json!({"sessionId": accepted.session_id.to_string()}),
    )
    .expect("explicit review_session IPC ok");
    assert_eq!(
        explicit["files"].as_array().map(|files| files.len()),
        Some(1)
    );

    // An empty active session returns `files: []` and no baseline.
    runtime.new_session().await.expect("fresh session");
    let empty = invoke_ipc(&webview, "review_session", json!({"sessionId": null}))
        .expect("empty review_session IPC ok");
    assert_eq!(empty["files"], json!([]));
    assert_eq!(empty["baseline"], serde_json::Value::Null);
    assert_eq!(
        empty["totals"],
        json!({"files": 0, "additions": 0, "deletions": 0, "truncated": false})
    );

    // Malformed ids reject cleanly over IPC too.
    let error = invoke_ipc(
        &webview,
        "review_session",
        json!({"sessionId": "not-a-uuid"}),
    )
    .expect_err("malformed session id rejected over IPC");
    assert!(
        error.to_string().contains("invalid session id"),
        "unexpected IPC error: {error}"
    );

    // The IPC review stayed read-only: edits intact, no user `.git`.
    assert_eq!(fixture.read_workspace_file("ipc-review.txt"), "after\n");
    assert!(!fixture.workspace.join(".git").exists());

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T68: source-aware Review — Git uncommitted / branch sources through
// AppRuntime and the Tauri IPC boundary.
// ---------------------------------------------------------------------------

/// Run one Git command in a desktop test workspace (commit callers pass a
/// local identity inline; ambient repository env is scrubbed).
fn t68_git(workspace: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(args)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("spawn git in desktop test");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn t68_commit(workspace: &Path, message: &str) {
    t68_git(workspace, &["add", "-A"]);
    t68_git(
        workspace,
        &[
            "-c",
            "user.name=TC Test",
            "-c",
            "user.email=tc@example.test",
            "commit",
            "-qm",
            message,
        ],
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_changes_reviews_git_sources_and_guards_them() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("app.txt", "v1\n");
    fixture.write_workspace_file("old.txt", "old\n");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    let active = runtime.new_session().await.expect("active session");
    let active_id = active.session.id;

    // Non-git workspace: clean errors for both Git sources; session source
    // keeps working and reports Git metadata as absent.
    assert_eq!(
        runtime
            .review_changes("uncommitted", None, None)
            .await
            .expect_err("non-git uncommitted"),
        "Not a git repository."
    );
    assert_eq!(
        runtime
            .review_changes("branch", None, None)
            .await
            .expect_err("non-git branch"),
        "Not a git repository."
    );
    let plain_session = runtime
        .review_changes("session", None, None)
        .await
        .expect("session review");
    assert_eq!(plain_session.source, ReviewSource::Session);
    assert_eq!(plain_session.label.as_deref(), Some("Session"));
    assert!(!plain_session.is_git);
    assert!(plain_session.bases.is_empty());
    assert!(plain_session.files.is_empty());

    // Invalid source, malformed and unknown ids are clean errors.
    let invalid_source = runtime
        .review_changes("bogus", None, None)
        .await
        .expect_err("invalid source");
    assert!(
        invalid_source.contains("invalid review source `bogus`"),
        "{invalid_source}"
    );
    let malformed = runtime
        .review_changes("uncommitted", None, Some("not-a-uuid"))
        .await
        .expect_err("malformed id");
    assert!(malformed.contains("invalid session id"), "{malformed}");
    let unknown = runtime
        .review_changes("uncommitted", None, Some(&Uuid::new_v4().to_string()))
        .await
        .expect_err("unknown id");
    assert!(unknown.contains("was not found"), "{unknown}");

    // Initialize a real repository (commits the fixture's project config, app
    // and old.txt as the initial commit on `main`).
    init_git_workspace(&fixture.workspace);

    // Uncommitted: staged modification, unstaged deletion and untracked file.
    fixture.write_workspace_file("app.txt", "v2\n");
    t68_git(&fixture.workspace, &["add", "app.txt"]);
    std::fs::remove_file(fixture.workspace.join("old.txt")).expect("delete old.txt");
    fixture.write_workspace_file("new.txt", "new\n");
    let status_before = t68_git(
        &fixture.workspace,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    );
    let index_before =
        std::fs::read(fixture.workspace.join(".git/index")).expect("read index before");

    let uncommitted = runtime
        .review_changes("uncommitted", None, Some(&active_id.to_string()))
        .await
        .expect("uncommitted review");
    assert_eq!(uncommitted.source, ReviewSource::Uncommitted);
    assert_eq!(uncommitted.label.as_deref(), Some("Working tree"));
    assert!(uncommitted.base.is_none());
    assert!(uncommitted.baseline.is_none());
    assert!(uncommitted.is_git);
    assert_eq!(uncommitted.current_branch.as_deref(), Some("main"));
    assert_eq!(uncommitted.bases, vec!["main".to_owned()]);
    assert_eq!(uncommitted.session_id, active_id);
    let uncommitted_paths: Vec<&str> = uncommitted
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(uncommitted_paths, vec!["app.txt", "new.txt", "old.txt"]);
    let app = uncommitted
        .files
        .iter()
        .find(|file| file.path == "app.txt")
        .expect("app file");
    assert_eq!(
        app.status,
        opencode_storage::review::ReviewFileStatus::Modified
    );
    assert_eq!((app.additions, app.deletions), (1, 1));
    assert!(app.diff.contains("-v1") && app.diff.contains("+v2"));
    let added = uncommitted
        .files
        .iter()
        .find(|file| file.path == "new.txt")
        .expect("new file");
    assert_eq!(
        added.status,
        opencode_storage::review::ReviewFileStatus::Added
    );
    assert!(added.diff.contains("+new"));
    let deleted = uncommitted
        .files
        .iter()
        .find(|file| file.path == "old.txt")
        .expect("old file");
    assert_eq!(
        deleted.status,
        opencode_storage::review::ReviewFileStatus::Deleted
    );
    assert_eq!(
        (
            uncommitted.totals.files,
            uncommitted.totals.additions,
            uncommitted.totals.deletions,
            uncommitted.totals.truncated,
        ),
        (3, 2, 2, false)
    );
    // Read-only: index bytes and status are unchanged and no lock is left.
    assert_eq!(
        std::fs::read(fixture.workspace.join(".git/index")).expect("read index after"),
        index_before
    );
    assert_eq!(
        t68_git(
            &fixture.workspace,
            &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        ),
        status_before
    );
    assert!(!fixture.workspace.join(".git/index.lock").exists());

    // Commit the working tree on main, add a feature-branch commit, and keep
    // one edit + one untracked file dirty on the feature branch.
    t68_commit(&fixture.workspace, "work");
    let base_sha = t68_git(&fixture.workspace, &["rev-parse", "HEAD"]);
    t68_git(&fixture.workspace, &["checkout", "-q", "-b", "feature"]);
    fixture.write_workspace_file("app.txt", "v3\n");
    t68_commit(&fixture.workspace, "feature work");
    fixture.write_workspace_file("app.txt", "v4\n");
    fixture.write_workspace_file("draft.txt", "draft\n");

    let branch = runtime
        .review_changes("branch", None, None)
        .await
        .expect("branch review");
    assert_eq!(branch.source, ReviewSource::Branch);
    assert_eq!(branch.base.as_deref(), Some("main"));
    assert_eq!(branch.label.as_deref(), Some("vs main"));
    assert_eq!(branch.current_branch.as_deref(), Some("feature"));
    assert_eq!(branch.bases.first().map(String::as_str), Some("main"));
    let branch_paths: Vec<&str> = branch.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(branch_paths, vec!["app.txt", "draft.txt"]);
    let branch_app = branch
        .files
        .iter()
        .find(|file| file.path == "app.txt")
        .expect("branch app");
    assert!(
        branch_app.diff.contains("-v2") && branch_app.diff.contains("+v4"),
        "{}",
        branch_app.diff
    );
    assert_eq!(branch.totals.files, 2);

    // Explicit base override + invalid bases.
    t68_git(&fixture.workspace, &["branch", "release", &base_sha]);
    let release = runtime
        .review_changes("branch", Some("release"), None)
        .await
        .expect("release base");
    assert_eq!(release.base.as_deref(), Some("release"));
    assert_eq!(release.label.as_deref(), Some("vs release"));
    assert_eq!(
        release
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        branch_paths
    );
    let bad_base = runtime
        .review_changes("branch", Some("does-not-exist"), None)
        .await
        .expect_err("bad base");
    assert!(
        bad_base.contains("Unknown base ref `does-not-exist`."),
        "{bad_base}"
    );
    let injected = runtime
        .review_changes("branch", Some("--output=/tmp/t68"), None)
        .await
        .expect_err("injected base");
    assert!(injected.contains("Invalid base ref"), "{injected}");
    // `base` is ignored by non-branch sources.
    let uncommitted_with_base = runtime
        .review_changes("uncommitted", Some("main"), None)
        .await
        .expect("base ignored");
    assert!(uncommitted_with_base.base.is_none());

    // A session from another Git workspace reviews that workspace read-only.
    let other = fixture.add_workspace("other-repo");
    std::fs::write(other.join("app.txt"), "other v1\n").expect("write other app");
    init_git_workspace(&other);
    std::fs::write(other.join("app.txt"), "other v2\n").expect("edit other app");
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let other_canonical = std::fs::canonicalize(&other).expect("canonical other workspace");
    let other_key = opencode_core::normalize_path(&other_canonical);
    let other_session = opencode_storage::repository::SqliteRepository::open(&db_path)
        .expect("open repository")
        .create_session(
            &opencode_storage::repository::NewSession::new(other_key, TEST_MODEL)
                .with_title("Other repo review"),
        )
        .expect("create other session");
    let cross = runtime
        .review_changes("uncommitted", None, Some(&other_session.id.to_string()))
        .await
        .expect("cross-workspace git review");
    assert_eq!(cross.session_id, other_session.id);
    assert_eq!(cross.files.len(), 1, "other files: {:?}", cross.files);
    assert_eq!(cross.files[0].path, "app.txt");
    assert!(cross.files[0].diff.contains("+other v2"));
    // The original workspace's changes are untouched by the read-only review.
    assert_eq!(fixture.read_workspace_file("app.txt"), "v4\n");
    assert_eq!(fixture.read_workspace_file("draft.txt"), "draft\n");

    // The session source still delegates to the snapshot review (empty, no
    // snapshots) and now carries the Git metadata additively.
    let session_again = runtime
        .review_changes("session", None, Some(&active_id.to_string()))
        .await
        .expect("session source");
    assert_eq!(session_again.source, ReviewSource::Session);
    assert!(session_again.is_git);
    assert_eq!(session_again.current_branch.as_deref(), Some("feature"));
    assert!(session_again.baseline.is_none());
    assert!(session_again.files.is_empty());

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_changes_ipc_command_has_the_source_aware_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let runtime =
        Arc::new(AppRuntime::start(fixture.options(), Arc::new(RecordingSink::new())).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");
    runtime.new_session().await.expect("active session");

    // Session source (non-git): additive metadata + old shape intact.
    let session = invoke_ipc(&webview, "review_changes", json!({"source": "session"}))
        .expect("session review_changes IPC");
    assert_eq!(session["source"], "session");
    assert_eq!(session["label"], "Session");
    assert_eq!(session["is_git"], false);
    assert_eq!(session["bases"], json!([]));
    assert_eq!(session["base"], Value::Null);
    assert_eq!(session["files"], json!([]));
    assert_eq!(session["baseline"], Value::Null);
    assert_eq!(
        session["totals"],
        json!({"files": 0, "additions": 0, "deletions": 0, "truncated": false})
    );

    // Real repository: uncommitted across the IPC boundary.
    fixture.write_workspace_file("app.txt", "v1\n");
    init_git_workspace(&fixture.workspace);
    fixture.write_workspace_file("app.txt", "v2\n");
    fixture.write_workspace_file("new.txt", "hi\n");
    let uncommitted = invoke_ipc(
        &webview,
        "review_changes",
        json!({"source": "uncommitted", "base": null, "sessionId": null}),
    )
    .expect("uncommitted review_changes IPC");
    assert_eq!(uncommitted["source"], "uncommitted");
    assert_eq!(uncommitted["label"], "Working tree");
    assert_eq!(uncommitted["base"], Value::Null);
    assert_eq!(uncommitted["is_git"], true);
    assert_eq!(uncommitted["current_branch"], "main");
    assert_eq!(uncommitted["bases"], json!(["main"]));
    assert_eq!(uncommitted["baseline"], Value::Null);
    let uncommitted_files = uncommitted["files"].as_array().expect("files array");
    assert_eq!(uncommitted_files.len(), 2);
    assert_eq!(uncommitted_files[0]["path"], "app.txt");
    assert_eq!(uncommitted_files[0]["status"], "modified");
    assert!(
        uncommitted_files[0].get("old_path").is_none(),
        "old_path is omitted for ordinary files: {}",
        uncommitted_files[0]
    );
    assert_eq!(uncommitted_files[1]["path"], "new.txt");
    assert_eq!(uncommitted_files[1]["status"], "added");
    assert!(uncommitted_files[1]["diff"]
        .as_str()
        .expect("diff")
        .contains("+hi"));
    assert_eq!(
        uncommitted["totals"],
        json!({"files": 2, "additions": 2, "deletions": 1, "truncated": false})
    );

    // Missing optional args (`base`, `sessionId`) default cleanly.
    let omitted = invoke_ipc(&webview, "review_changes", json!({"source": "uncommitted"}))
        .expect("optional args omitted");
    assert_eq!(omitted["label"], "Working tree");

    // Branch source over IPC: committed feature change vs the auto base.
    t68_commit(&fixture.workspace, "work");
    t68_git(&fixture.workspace, &["checkout", "-q", "-b", "feature"]);
    fixture.write_workspace_file("app.txt", "v3\n");
    t68_commit(&fixture.workspace, "feature");
    let branch = invoke_ipc(
        &webview,
        "review_changes",
        json!({"source": "branch", "sessionId": null}),
    )
    .expect("branch review_changes IPC");
    assert_eq!(branch["source"], "branch");
    assert_eq!(branch["base"], "main");
    assert_eq!(branch["label"], "vs main");
    assert_eq!(branch["current_branch"], "feature");
    assert_eq!(branch["bases"][0], "main");
    let branch_files = branch["files"].as_array().expect("branch files");
    assert_eq!(branch_files.len(), 1);
    assert_eq!(branch_files[0]["path"], "app.txt");
    let branch_diff = branch_files[0]["diff"].as_str().expect("branch diff");
    assert!(branch_diff.contains("-v2") && branch_diff.contains("+v3"));

    // The original `review_session` command still works and carries the
    // additive source/label/is_git/bases fields.
    let old = invoke_ipc(&webview, "review_session", json!({"sessionId": null}))
        .expect("old review_session IPC");
    assert_eq!(old["source"], "session");
    assert_eq!(old["label"], "Session");
    assert_eq!(old["is_git"], true);
    assert_eq!(old["current_branch"], "feature");
    assert_eq!(old["bases"], json!(["main"]));
    assert_eq!(old["files"], json!([]));

    // Clean errors over IPC.
    let bad_source = invoke_ipc(&webview, "review_changes", json!({"source": "everything"}))
        .expect_err("invalid source rejected");
    assert!(
        bad_source
            .to_string()
            .contains("invalid review source `everything`"),
        "{bad_source}"
    );
    let bad_base = invoke_ipc(
        &webview,
        "review_changes",
        json!({"source": "branch", "base": "nope"}),
    )
    .expect_err("unknown base rejected");
    assert!(
        bad_base.to_string().contains("Unknown base ref `nope`."),
        "{bad_base}"
    );
    let malformed = invoke_ipc(
        &webview,
        "review_changes",
        json!({"source": "uncommitted", "sessionId": "not-a-uuid"}),
    )
    .expect_err("malformed session rejected");
    assert!(
        malformed.to_string().contains("invalid session id"),
        "{malformed}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_cancels_the_active_turn_and_makes_the_runtime_unavailable() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("late reply"),
        Duration::from_secs(5),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.expect("new session");
    runtime
        .send_prompt("shut down soon")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    tokio::time::timeout(Duration::from_secs(8), runtime.shutdown())
        .await
        .expect("shutdown completes without hanging");
    // Idempotent: a second shutdown returns immediately.
    tokio::time::timeout(Duration::from_secs(1), runtime.shutdown())
        .await
        .expect("second shutdown returns");

    let bootstrap_error = runtime.bootstrap().await.expect_err("runtime is gone");
    assert!(bootstrap_error.contains("shut down"), "{bootstrap_error}");
    let prompt_error = runtime
        .send_prompt("anything")
        .await
        .expect_err("runtime is gone");
    assert!(prompt_error.contains("shut down"), "{prompt_error}");
    let cancel_error = runtime.cancel_turn().await.expect_err("runtime is gone");
    assert!(cancel_error.contains("shut down"), "{cancel_error}");
    let undo_error = runtime
        .undo_snapshot(Some(&session.session.id.to_string()))
        .await
        .expect_err("runtime is gone");
    assert!(undo_error.contains("shut down"), "{undo_error}");

    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Tauri invoke contract + real Tauri event emitter (mock runtime)
// ---------------------------------------------------------------------------

/// Mock Tauri context with the updater plugin's config object present but no
/// feed endpoints. The plugin requires `plugins.updater` to deserialize even in
/// tests; an empty endpoint list exercises the fail-closed/unavailable path
/// without any network access.
pub(crate) fn mock_context_with_updater_plugin() -> tauri::Context<MockRuntime> {
    let mut context = mock_context(noop_assets());
    context
        .config_mut()
        .plugins
        .0
        .insert("updater".to_owned(), json!({"pubkey": "", "endpoints": []}));
    context
}

/// Send one JS-style `invoke` through the mock Tauri runtime and decode the
/// JSON response. `args` mirrors the JS payload (camelCase keys).
pub(crate) fn invoke_ipc(
    webview: &WebviewWindow<MockRuntime>,
    command: &str,
    args: Value,
) -> Result<Value, Value> {
    let request = InvokeRequest {
        cmd: command.to_owned(),
        callback: CallbackFn(0),
        error: CallbackFn(1),
        url: if cfg!(any(windows, target_os = "android")) {
            "http://tauri.localhost".parse().expect("valid invoke url")
        } else {
            "tauri://localhost".parse().expect("valid invoke url")
        },
        body: InvokeBody::Json(args),
        headers: Default::default(),
        invoke_key: INVOKE_KEY.to_owned(),
    };
    get_ipc_response(webview, request).map(|body| {
        body.deserialize::<Value>()
            .expect("IPC response body is JSON")
    })
}

/// Wait until a payload captured by the app-level `"agent-event"` listener
/// matches `predicate`.
pub(crate) async fn wait_for_captured_event(
    events: &Mutex<Vec<Value>>,
    predicate: impl Fn(&Value) -> bool,
    timeout: Duration,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        {
            let guard = match events.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(found) = guard.iter().find(|event| predicate(event)) {
                return found.clone();
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a Tauri `agent-event` payload"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Full JS → Tauri command → `AppRuntime` → `TauriEventSink` → `"agent-event"`
/// path, exercised with the mock Tauri runtime and a scripted provider.
///
/// This locks down the invoke command names, Tauri's default camelCase argument
/// renaming (`requestId`, `sessionId`, `modelId`), the snake_case DTO payloads
/// and the fact that the real `TauriEventSink` emits every runtime event as
/// `"agent-event"` with a JSON payload.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tauri_ipc_commands_and_agent_event_channel_work_end_to_end() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("ipc.txt", "via ipc\n")),
        ScriptedTurn::new(text_turn("IPC done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("ipc.txt", "before\n");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let listener_captured = Arc::clone(&captured);
    app.listen(crate::AGENT_EVENT_NAME, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match listener_captured.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `bootstrap` (no args) → snake_case snapshot DTO.
    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap IPC ok");
    assert_eq!(boot["model_id"], TEST_MODEL);
    assert_eq!(boot["mode"], "build");
    assert_eq!(boot["busy"], false);
    assert!(boot["session"].is_null());
    assert_eq!(boot["models"].as_array().map(Vec::len), Some(2));

    // `new_session` (no args) → SessionDetail DTO.
    let created = invoke_ipc(&webview, "new_session", json!({})).expect("new_session IPC ok");
    let session_id = created["session"]["id"]
        .as_str()
        .expect("session id string")
        .to_owned();
    assert_eq!(created["mode"], "build");
    assert_eq!(created["model_id"], TEST_MODEL);
    assert_eq!(created["messages"], json!([]));

    // `send_prompt` starts the turn and returns immediately.
    let sent = invoke_ipc(&webview, "send_prompt", json!({"prompt": "write ipc.txt"}))
        .expect("send_prompt IPC ok");
    assert_eq!(sent["session_id"], session_id.as_str());

    // A real Tauri app-level listener receives the `"agent-event"` payloads
    // emitted by `TauriEventSink`; the permission request arrives mid-turn.
    let requested = wait_for_captured_event(
        &captured,
        |event| event["type"] == "permission_requested",
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(requested["request"]["action"], "edit");
    assert_eq!(requested["request"]["session_id"], session_id.as_str());
    assert!(requested["request"]["target"]
        .as_str()
        .unwrap_or_default()
        .ends_with("ipc.txt"));
    let request_id = requested["request"]["id"]
        .as_str()
        .expect("permission request id")
        .to_owned();
    assert_eq!(fixture.read_workspace_file("ipc.txt"), "before\n");

    // T55: `steer_prompt` is registered over IPC and returns the snake_case
    // `{session_id, message_id}` receipt while the turn is busy (the tool is
    // waiting on its permission answer, so the steer waits for the boundary).
    let steer_text = "After the tool finishes, reply with exactly IPC_STEER_OK";
    let steered = invoke_ipc(&webview, "steer_prompt", json!({"prompt": steer_text}))
        .expect("steer_prompt IPC ok");
    assert_eq!(steered["session_id"], session_id.as_str());
    let steer_message_id = steered["message_id"]
        .as_str()
        .expect("steer message_id string")
        .to_owned();
    assert!(
        Uuid::parse_str(&steer_message_id).is_ok(),
        "steer receipt carries a UUID message id: {steered}"
    );

    // JS camelCase key `requestId` maps to Rust `request_id`.
    let replied = invoke_ipc(
        &webview,
        "reply_permission",
        json!({"requestId": request_id, "decision": "allow"}),
    )
    .expect("reply_permission IPC ok");
    assert_eq!(replied, json!(true));

    // The steer is announced at the step boundary with the receipt's id.
    let injected = wait_for_captured_event(
        &captured,
        |event| {
            event["type"] == "steer_injected"
                && event["message_id"] == steer_message_id.as_str()
                && event["text"] == steer_text
                && event["session_id"] == session_id.as_str()
        },
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(injected["message_id"], steer_message_id.as_str());
    assert_eq!(injected["text"], steer_text);

    let finished = wait_for_captured_event(
        &captured,
        |event| {
            event["type"] == "turn_finished"
                && event["reason"] == "completed"
                && event["session_id"] == session_id.as_str()
        },
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(finished["steps"], 2);
    assert_eq!(fixture.read_workspace_file("ipc.txt"), "via ipc\n");

    // Every event travelled through the real Tauri emitter under "agent-event".
    {
        let events = match captured.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let types: Vec<&str> = events
            .iter()
            .filter_map(|event| event["type"].as_str())
            .collect();
        for expected in [
            "session_created",
            "tool_call_started",
            "permission_requested",
            "permission_resolved",
            "tool_call_completed",
            "steer_injected",
            "text_delta",
            "step_finished",
            "turn_finished",
        ] {
            assert!(
                types.contains(&expected),
                "missing `{expected}` in captured agent-event types {types:?}"
            );
        }
    }

    // T55: a steer after the turn ended is a clean rejection, not a crash.
    let late = invoke_ipc(&webview, "steer_prompt", json!({"prompt": "late steer"}))
        .expect_err("idle steer_prompt must reject");
    assert_eq!(late.as_str(), Some("No turn is running."));

    // `list_sessions` returns DTOs with the documented fields only.
    let listed = invoke_ipc(&webview, "list_sessions", json!({})).expect("list_sessions IPC ok");
    let sessions = listed.as_array().expect("sessions array");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], session_id.as_str());
    assert_eq!(sessions[0]["model_id"], TEST_MODEL);
    assert_eq!(sessions[0]["mode"], "build");
    assert!(sessions[0].get("workspace_path").is_none());

    // `switch_mode` takes `{ mode }` and persists through the runner.
    let mode =
        invoke_ipc(&webview, "switch_mode", json!({"mode": "plan"})).expect("switch_mode IPC ok");
    assert_eq!(mode, json!("plan"));
    let listed = invoke_ipc(&webview, "list_sessions", json!({})).expect("list_sessions IPC ok");
    assert_eq!(listed[0]["mode"], "plan");

    let models = invoke_ipc(&webview, "list_models", json!({})).expect("list_models IPC ok");
    assert_eq!(models.as_array().map(Vec::len), Some(2));

    // `undo_snapshot` takes `{ sessionId }`; the write turn captured the file.
    let undone = invoke_ipc(&webview, "undo_snapshot", json!({"sessionId": session_id}))
        .expect("undo_snapshot IPC ok");
    assert_eq!(undone["session_id"], session_id.as_str());
    assert_eq!(undone["restored_files"], json!(["ipc.txt"]));
    assert_eq!(fixture.read_workspace_file("ipc.txt"), "before\n");

    // T58: `redo_snapshot` takes the same `{sessionId}` argument and restores
    // the pre-undo state; a following undo returns to the snapshot state.
    let redone = invoke_ipc(&webview, "redo_snapshot", json!({"sessionId": session_id}))
        .expect("redo_snapshot IPC ok");
    assert_eq!(redone["session_id"], session_id.as_str());
    assert_eq!(redone["restored_files"], json!(["ipc.txt"]));
    assert_eq!(redone["undo_available"], 1);
    assert_eq!(redone["redo_available"], 0);
    assert_eq!(fixture.read_workspace_file("ipc.txt"), "via ipc\n");
    let undone_again = invoke_ipc(&webview, "undo_snapshot", json!({"sessionId": session_id}))
        .expect("second undo_snapshot IPC ok");
    assert_eq!(undone_again["restored_files"], json!(["ipc.txt"]));
    assert_eq!(undone_again["undo_available"], 0);
    assert_eq!(undone_again["redo_available"], 1);
    assert_eq!(fixture.read_workspace_file("ipc.txt"), "before\n");

    // `load_session` takes `{ sessionId }` and restores the transcript.
    let loaded = invoke_ipc(&webview, "load_session", json!({"sessionId": session_id}))
        .expect("load_session IPC ok");
    assert_eq!(loaded["session"]["id"], session_id.as_str());
    assert_eq!(loaded["mode"], "plan");
    assert!(!loaded["messages"]
        .as_array()
        .expect("messages array")
        .is_empty());

    // `set_model` takes `{ modelId }`.
    let switched = invoke_ipc(&webview, "set_model", json!({"modelId": CHEAP_MODEL}))
        .expect("set_model IPC ok");
    assert_eq!(switched["model_id"], CHEAP_MODEL);
    assert_eq!(switched["session"]["model_id"], CHEAP_MODEL);

    // `sessionId: null` targets the active session; a brand-new session has no
    // snapshot and the Err(String) crosses IPC as a clean error value.
    let fresh = invoke_ipc(&webview, "new_session", json!({})).expect("new_session IPC ok");
    assert_eq!(fresh["mode"], "plan");
    let no_snapshot = invoke_ipc(&webview, "undo_snapshot", json!({"sessionId": null}))
        .expect_err("fresh session has no snapshot");
    assert!(
        no_snapshot
            .as_str()
            .unwrap_or_default()
            .contains("nothing to undo"),
        "clean error payload: {no_snapshot}"
    );
    let no_redo = invoke_ipc(&webview, "redo_snapshot", json!({"sessionId": null}))
        .expect_err("fresh session has nothing to redo");
    assert_eq!(no_redo.as_str(), Some("Nothing to redo."));

    let cancelled = invoke_ipc(&webview, "cancel_turn", json!({})).expect("cancel_turn IPC ok");
    assert_eq!(cancelled, json!(false));

    let second_workspace = fixture.add_workspace("workspace-two");
    let opened = invoke_ipc(
        &webview,
        "open_workspace",
        json!({"path": second_workspace.to_string_lossy()}),
    )
    .expect("open_workspace IPC ok");
    assert!(opened["workspace_path"]
        .as_str()
        .unwrap_or_default()
        .ends_with("/workspace-two"));
    assert_eq!(opened["sessions"], json!([]));

    // Tauri's default argument renaming is camelCase: a snake_case key is not
    // the JS contract and is rejected at the IPC boundary.
    let wrong_case = invoke_ipc(&webview, "load_session", json!({"session_id": session_id}))
        .expect_err("snake_case session_id is not the JS invoke contract");
    assert!(
        wrong_case.is_string() || wrong_case.is_object(),
        "unexpected IPC error payload: {wrong_case}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// The updater commands are registered in the real command table and fail
/// closed in the mock context, where the updater plugin has no feed endpoints.
/// This locks down the IPC command names, the `UpdateFeedStatus` field shape and
/// the clean error payload without any network access.
#[tokio::test]
async fn updater_ipc_commands_are_registered_and_report_unavailable_feed() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // No configured endpoints in the mock context → displayable unavailable
    // status, not an invoke error.
    let status =
        invoke_ipc(&webview, "check_update_feed", json!({})).expect("check_update_feed IPC ok");
    assert_eq!(status["available"], false);
    assert!(status["version"].is_null());
    let notes = status["notes"]
        .as_str()
        .expect("unavailable feed carries explanatory notes");
    assert!(notes.contains("Updater unavailable"), "notes: {notes}");

    // `install_native_update` is registered and surfaces a clean error when the
    // updater cannot be built; the lock guard must be released on that error.
    let error = invoke_ipc(&webview, "install_native_update", json!({}))
        .expect_err("install fails closed without an updater config");
    assert!(
        error
            .as_str()
            .unwrap_or_default()
            .contains("Updater unavailable"),
        "clean error payload: {error}"
    );
    assert!(
        runtime.try_lock_update().is_some(),
        "a failed install must not leave the update lock held"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Guided first-run onboarding: setup info, complete_setup and IPC
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_info_reports_workspace_models_and_key_detection() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;

    // Startup failed (no key yet), but setup info still describes everything a
    // brand-new user needs: workspace, provider cards, models and key state.
    let info = runtime.setup_info().await.expect("setup info before key");
    assert_eq!(
        info.workspace_path,
        fixture.canonical_workspace().display().to_string()
    );
    assert_eq!(info.configured_model, None);
    assert_eq!(info.preferred_provider.as_deref(), Some("anthropic"));
    let ids: Vec<&str> = info.providers.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["anthropic", "openai"]);

    let anthropic = &info.providers[0];
    assert_eq!(anthropic.label, "Anthropic (Claude)");
    assert!(anthropic
        .description
        .contains("Claude Sonnet and Haiku models"));
    assert_eq!(anthropic.env_var, SETUP_ANTHROPIC_ENV);
    assert_eq!(anthropic.key_source, KeySource::Missing);
    assert_eq!(
        anthropic.key_url.as_deref(),
        Some("https://console.anthropic.com/settings/keys")
    );
    assert_eq!(anthropic.key_placeholder, "sk-ant-…");
    assert_eq!(anthropic.recommended_model, TEST_MODEL);
    assert_eq!(
        anthropic
            .models
            .iter()
            .map(|model| (model.id.as_str(), model.context_window))
            .collect::<Vec<_>>(),
        [(TEST_MODEL, 200_000), (CHEAP_MODEL, 100_000)]
    );

    let openai = &info.providers[1];
    assert_eq!(openai.label, "OpenAI (GPT)");
    assert_eq!(openai.env_var, SETUP_OPENAI_ENV);
    assert_eq!(openai.key_source, KeySource::Missing);
    assert_eq!(
        openai.key_url.as_deref(),
        Some("https://platform.openai.com/api-keys")
    );
    assert_eq!(openai.key_placeholder, "sk-…");
    assert_eq!(openai.recommended_model, SETUP_OPENAI_MODEL);
    assert_eq!(openai.models.len(), 1);
    assert_eq!(openai.models[0].context_window, 128_000);

    // A stored key is detected on the next call and becomes the preferred
    // provider (no configured model yet), without restarting the runtime.
    fixture
        .auth()
        .save_api_key("openai", "sk-openai-stored")
        .expect("store openai key");
    let info = runtime
        .setup_info()
        .await
        .expect("setup info after stored key");
    assert_eq!(info.providers[0].key_source, KeySource::Missing);
    assert_eq!(info.providers[1].key_source, KeySource::Stored);
    assert_eq!(info.preferred_provider.as_deref(), Some("openai"));

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_info_prefers_the_configured_provider_and_uses_the_live_runtime_workspace() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    fixture
        .auth()
        .save_api_key("anthropic", "sk-ant-live")
        .expect("store anthropic key");
    fixture
        .auth()
        .save_api_key("openai", "sk-openai-live")
        .expect("store openai key");
    std::fs::create_dir_all(&fixture.paths.global_config_dir).expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        format!("default_model = \"{SETUP_OPENAI_MODEL}\"\n"),
    )
    .expect("write global config");

    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;

    // The live runtime selects the configured OpenAI model, so setup info
    // reports that model's provider (not the first catalog provider).
    let info = runtime
        .setup_info()
        .await
        .expect("setup info with live runtime");
    assert_eq!(
        info.workspace_path,
        fixture.canonical_workspace().display().to_string()
    );
    assert_eq!(info.configured_model.as_deref(), Some(SETUP_OPENAI_MODEL));
    assert_eq!(info.preferred_provider.as_deref(), Some("openai"));
    assert!(info
        .providers
        .iter()
        .all(|provider| provider.key_source == KeySource::Stored));

    // After opening another workspace, setup info follows the live runtime.
    let other = fixture
        .workspace
        .parent()
        .expect("workspace parent")
        .join("other-workspace");
    std::fs::create_dir_all(&other).expect("create other workspace");
    let opened = runtime
        .open_workspace(other.to_str().expect("other workspace utf8"))
        .await
        .expect("open second workspace");
    let other_canonical =
        opencode_tui::runtime::canonicalize_workspace(&other).expect("canonical other workspace");
    let info = runtime
        .setup_info()
        .await
        .expect("setup info after open_workspace");
    assert_eq!(info.workspace_path, other_canonical.display().to_string());
    assert_eq!(
        opened.workspace_path,
        opencode_core::normalize_path(&other_canonical)
    );
    assert_eq!(info.configured_model.as_deref(), Some(SETUP_OPENAI_MODEL));
    assert_eq!(info.preferred_provider.as_deref(), Some("openai"));

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_setup_saves_auth_and_config_and_opens_a_ready_workbench() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("Setup works."))]).await;
    let fixture = SetupFixture::new(&provider.base_url);
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = AppRuntime::start(fixture.options(), event_sink).await;

    // Before onboarding, bootstrap fails cleanly: a brand-new config has no
    // default model yet (and no key), so setup is required.
    let startup_error = runtime.bootstrap().await.expect_err("setup blocks startup");
    assert!(
        startup_error.contains("no model configured for `build` mode"),
        "unexpected startup error: {startup_error}"
    );

    let snapshot = runtime
        .complete_setup(
            "anthropic",
            CHEAP_MODEL,
            Some("  sk-ant-setup-key  "),
            &fixture.workspace_arg(),
        )
        .await
        .expect("complete setup");
    assert_eq!(snapshot.model_id, CHEAP_MODEL);
    assert_eq!(
        snapshot.workspace_path,
        opencode_core::normalize_path(&fixture.canonical_workspace())
    );
    assert_eq!(snapshot.mode, AgentMode::Build);
    assert!(!snapshot.busy);
    assert!(snapshot.session.is_none());
    assert!(snapshot.sessions.is_empty());
    assert!(snapshot.models.iter().any(|model| model.id == CHEAP_MODEL));

    // Auth: trimmed key saved, file stays private (0600 on Unix).
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("anthropic")
            .expect("read stored key")
            .as_deref(),
        Some("sk-ant-setup-key")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&fixture.paths.auth_file)
            .expect("auth metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "auth.toml must stay 0600");
    }

    // Global config: chosen default model plus read-only onboarding defaults;
    // edit/shell/webfetch/mcp stay at their safe `ask` default.
    let global = fixture.global_config().expect("global config written");
    let parsed: toml::Table = global.parse().expect("global config parses");
    assert_eq!(
        parsed.get("default_model").and_then(toml::Value::as_str),
        Some(CHEAP_MODEL)
    );
    let permissions = parsed
        .get("permissions")
        .and_then(toml::Value::as_table)
        .expect("permissions table");
    assert_eq!(permissions.len(), 4);
    for action in ["read", "glob", "grep", "subagent"] {
        assert_eq!(
            permissions.get(action).and_then(toml::Value::as_str),
            Some("allow"),
            "expected `{action} = allow`"
        );
    }
    for action in ["edit", "shell", "webfetch", "mcp"] {
        assert!(!permissions.contains_key(action), "unexpected `{action}`");
    }
    let effective = load_config(&fixture.paths).expect("load effective config");
    assert_eq!(effective.default_model.as_deref(), Some(CHEAP_MODEL));
    assert_eq!(effective.permission_rules().len(), 4);

    // Setup info reflects the saved key and chosen model immediately.
    let info = runtime.setup_info().await.expect("setup info after setup");
    assert_eq!(info.providers[0].key_source, KeySource::Stored);
    assert_eq!(info.configured_model.as_deref(), Some(CHEAP_MODEL));
    assert_eq!(info.preferred_provider.as_deref(), Some("anthropic"));

    // bootstrap works without restart, and a prompt uses the saved key + model.
    let ready = runtime.bootstrap().await.expect("bootstrap after setup");
    assert_eq!(ready.model_id, CHEAP_MODEL);
    assert_eq!(ready.workspace_path, snapshot.workspace_path);
    let sent = runtime
        .send_prompt("Say hi")
        .await
        .expect("send prompt after setup");
    let finished = wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        ),
        "unexpected turn finish: {finished:?}"
    );
    let after_turn = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_turn.model_id, CHEAP_MODEL);
    assert!(after_turn.messages.len() >= 2, "turn messages persisted");
    assert!(
        provider
            .requests()
            .iter()
            .any(|body| body.contains(CHEAP_MODEL)),
        "the provider request must use the selected model"
    );

    // A fresh runtime (next app launch) also selects the saved model + key.
    runtime.shutdown().await;
    let restarted_sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let restarted = AppRuntime::start(fixture.options(), restarted_sink).await;
    let restarted_snapshot = restarted
        .bootstrap()
        .await
        .expect("restart resolves the saved model and key");
    assert_eq!(restarted_snapshot.model_id, CHEAP_MODEL);
    assert_eq!(restarted_snapshot.workspace_path, snapshot.workspace_path);
    restarted.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_setup_merges_global_config_and_preserves_existing_permissions() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    std::fs::create_dir_all(&fixture.paths.global_config_dir).expect("create config dir");
    let existing = "compaction_threshold = 0.6\n\
                    max_steps_per_turn = 12\n\n\
                    [agents.explore]\n\
                    model = \"cheap-model\"\n\n\
                    [permissions]\n\
                    edit = \"allow\"\n\
                    shell = \"deny\"\n";
    std::fs::write(&fixture.paths.global_config, existing).expect("write existing config");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;

    let snapshot = runtime
        .complete_setup(
            "anthropic",
            TEST_MODEL,
            Some("sk-ant-existing-config"),
            &fixture.workspace_arg(),
        )
        .await
        .expect("complete setup over existing config");
    assert_eq!(snapshot.model_id, TEST_MODEL);

    let global = fixture.global_config().expect("global config still exists");
    let parsed: toml::Table = global.parse().expect("merged config parses");
    assert_eq!(
        parsed.get("default_model").and_then(toml::Value::as_str),
        Some(TEST_MODEL)
    );
    assert_eq!(
        parsed
            .get("compaction_threshold")
            .and_then(toml::Value::as_float),
        Some(0.6)
    );
    assert_eq!(
        parsed
            .get("max_steps_per_turn")
            .and_then(toml::Value::as_integer),
        Some(12)
    );
    let permissions = parsed
        .get("permissions")
        .and_then(toml::Value::as_table)
        .expect("existing permissions kept");
    assert_eq!(permissions.len(), 2);
    assert_eq!(
        permissions.get("edit").and_then(toml::Value::as_str),
        Some("allow")
    );
    assert_eq!(
        permissions.get("shell").and_then(toml::Value::as_str),
        Some("deny")
    );
    // No onboarding defaults were added on top of an existing permission table.
    for action in ["read", "glob", "grep", "subagent"] {
        assert!(!permissions.contains_key(action), "unexpected `{action}`");
    }
    let agents = parsed
        .get("agents")
        .and_then(toml::Value::as_table)
        .expect("agents preserved");
    assert_eq!(
        agents
            .get("explore")
            .and_then(toml::Value::as_table)
            .and_then(|explore| explore.get("model"))
            .and_then(toml::Value::as_str),
        Some(CHEAP_MODEL)
    );

    let effective = load_config(&fixture.paths).expect("load effective config");
    assert_eq!(effective.default_model.as_deref(), Some(TEST_MODEL));
    assert_eq!(
        effective.model_id_for_mode(AgentMode::Explore),
        Some(CHEAP_MODEL)
    );
    assert_eq!(effective.permission_rules().len(), 2);

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_setup_rejects_invalid_input_without_writing_auth_or_config() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;
    let workspace = fixture.workspace_arg();
    let missing = fixture
        .workspace
        .parent()
        .expect("workspace parent")
        .join("missing-workspace");
    let missing = missing.to_string_lossy().into_owned();

    // Invalid workspace: rejected before any write, even with a pasted key.
    let error = runtime
        .complete_setup("anthropic", TEST_MODEL, Some("sk-never-saved"), &missing)
        .await
        .expect_err("missing workspace rejected");
    assert!(error.contains("Cannot open workspace"), "error: {error}");
    assert!(!fixture.paths.auth_file.exists(), "no auth.toml written");
    assert!(
        !fixture.paths.global_config.exists(),
        "no config.toml written"
    );

    // Unknown provider, unknown model and a model from the other provider.
    let error = runtime
        .complete_setup("acme", TEST_MODEL, Some("sk-never-saved"), &workspace)
        .await
        .expect_err("unknown provider rejected");
    assert!(error.contains("Unknown provider `acme`"), "error: {error}");
    let error = runtime
        .complete_setup(
            "anthropic",
            "missing-model",
            Some("sk-never-saved"),
            &workspace,
        )
        .await
        .expect_err("unknown model rejected");
    assert!(error.contains("not in the model catalog"), "error: {error}");
    let error = runtime
        .complete_setup(
            "anthropic",
            SETUP_OPENAI_MODEL,
            Some("sk-never-saved"),
            &workspace,
        )
        .await
        .expect_err("cross-provider model rejected");
    assert!(
        error.contains("not available for Anthropic"),
        "error: {error}"
    );

    // Missing key (omitted or blank): readable inline prompt, nothing written.
    let error = runtime
        .complete_setup("anthropic", TEST_MODEL, None, &workspace)
        .await
        .expect_err("missing key rejected");
    assert_eq!(error, "Paste your Anthropic API key to continue.");
    let error = runtime
        .complete_setup("anthropic", TEST_MODEL, Some("   "), &workspace)
        .await
        .expect_err("blank key rejected");
    assert_eq!(error, "Paste your Anthropic API key to continue.");
    assert!(!fixture.paths.auth_file.exists(), "no auth.toml written");
    assert!(
        !fixture.paths.global_config.exists(),
        "no config.toml written"
    );

    // A malformed existing config is never overwritten or destroyed, and the
    // key is not saved before the config is known to be valid.
    std::fs::create_dir_all(&fixture.paths.global_config_dir).expect("create config dir");
    std::fs::write(&fixture.paths.global_config, "default_model = [\n").expect("write config");
    let error = runtime
        .complete_setup("anthropic", TEST_MODEL, Some("sk-never-saved"), &workspace)
        .await
        .expect_err("malformed config rejected");
    assert!(
        error.contains("Could not read your current configuration"),
        "error: {error}"
    );
    assert!(
        !fixture.paths.auth_file.exists(),
        "auth untouched on malformed config"
    );
    assert_eq!(
        fixture.global_config().as_deref(),
        Some("default_model = [\n"),
        "malformed config must be preserved byte-for-byte"
    );

    // Rejected attempts leave the runtime usable: a valid call still succeeds.
    std::fs::remove_file(&fixture.paths.global_config).expect("remove malformed config");
    let snapshot = runtime
        .complete_setup("anthropic", TEST_MODEL, Some("  sk-valid  "), &workspace)
        .await
        .expect("valid setup after rejected attempts");
    assert_eq!(snapshot.model_id, TEST_MODEL);
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("anthropic")
            .expect("stored key")
            .as_deref(),
        Some("sk-valid")
    );

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_setup_reuses_a_stored_key_and_rotates_it_when_a_new_key_is_pasted() {
    let fixture = SetupFixture::new("http://127.0.0.1:9");
    fixture
        .auth()
        .save_api_key("anthropic", "sk-ant-stored")
        .expect("seed stored key");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;

    // Stored auth is detected as soon as the app opens; no retyping needed.
    let info = runtime.setup_info().await.expect("setup info");
    assert_eq!(info.providers[0].key_source, KeySource::Stored);
    assert_eq!(info.preferred_provider.as_deref(), Some("anthropic"));

    // One-click-ish: no key argument reuses the saved key.
    let snapshot = runtime
        .complete_setup("anthropic", TEST_MODEL, None, &fixture.workspace_arg())
        .await
        .expect("stored key setup");
    assert_eq!(snapshot.model_id, TEST_MODEL);
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("anthropic")
            .expect("stored key")
            .as_deref(),
        Some("sk-ant-stored")
    );
    let parsed: toml::Table = fixture
        .global_config()
        .expect("config written")
        .parse()
        .expect("config parses");
    assert_eq!(
        parsed.get("default_model").and_then(toml::Value::as_str),
        Some(TEST_MODEL)
    );

    // Changing key + model while a runtime is already running rebuilds it with
    // the newly selected model and rotates the saved key.
    let snapshot = runtime
        .complete_setup(
            "anthropic",
            CHEAP_MODEL,
            Some("  sk-ant-rotated  "),
            &fixture.workspace_arg(),
        )
        .await
        .expect("reconfigure with rotated key");
    assert_eq!(snapshot.model_id, CHEAP_MODEL);
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("anthropic")
            .expect("stored key")
            .as_deref(),
        Some("sk-ant-rotated")
    );
    let parsed: toml::Table = fixture
        .global_config()
        .expect("config exists")
        .parse()
        .expect("config parses");
    assert_eq!(
        parsed.get("default_model").and_then(toml::Value::as_str),
        Some(CHEAP_MODEL)
    );
    let ready = runtime.bootstrap().await.expect("bootstrap after rotation");
    assert_eq!(ready.model_id, CHEAP_MODEL);

    runtime.shutdown().await;
}

#[tokio::test]
async fn setup_ipc_commands_are_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = SetupFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `get_setup_info` is registered and returns snake_case DTO fields.
    let info = invoke_ipc(&webview, "get_setup_info", json!({})).expect("get_setup_info IPC");
    assert_eq!(
        info["workspace_path"],
        fixture.canonical_workspace().display().to_string()
    );
    assert!(info["configured_model"].is_null());
    assert_eq!(info["preferred_provider"], "anthropic");
    assert_eq!(info["providers"][0]["id"], "anthropic");
    assert_eq!(info["providers"][0]["label"], "Anthropic (Claude)");
    assert_eq!(info["providers"][0]["env_var"], SETUP_ANTHROPIC_ENV);
    assert_eq!(info["providers"][0]["key_source"], "missing");
    assert_eq!(
        info["providers"][0]["key_url"],
        "https://console.anthropic.com/settings/keys"
    );
    assert_eq!(info["providers"][0]["key_placeholder"], "sk-ant-…");
    assert_eq!(info["providers"][0]["recommended_model"], TEST_MODEL);
    assert_eq!(info["providers"][0]["models"][0]["id"], TEST_MODEL);
    assert_eq!(info["providers"][0]["models"][1]["id"], CHEAP_MODEL);
    assert_eq!(info["providers"][1]["label"], "OpenAI (GPT)");
    assert_eq!(info["providers"][1]["env_var"], SETUP_OPENAI_ENV);
    assert_eq!(info["providers"][1]["key_source"], "missing");

    // A missing key (camelCase `apiKey` omitted/null) rejects with the inline
    // message and leaves auth + config untouched.
    let error = invoke_ipc(
        &webview,
        "complete_setup",
        json!({
            "provider": "anthropic",
            "model": TEST_MODEL,
            "apiKey": null,
            "workspace": fixture.workspace_arg(),
        }),
    )
    .expect_err("missing key must reject over IPC");
    assert_eq!(
        error.as_str(),
        Some("Paste your Anthropic API key to continue.")
    );
    assert!(!fixture.paths.auth_file.exists());
    assert!(!fixture.paths.global_config.exists());

    // The documented camelCase args save auth + global config and return the
    // same WorkspaceSnapshot shape as `bootstrap`/`open_workspace`.
    let snapshot = invoke_ipc(
        &webview,
        "complete_setup",
        json!({
            "provider": "anthropic",
            "model": CHEAP_MODEL,
            "apiKey": "sk-ipc-setup-key",
            "workspace": fixture.workspace_arg(),
        }),
    )
    .expect("complete_setup IPC ok");
    assert_eq!(snapshot["model_id"], CHEAP_MODEL);
    assert_eq!(
        snapshot["workspace_path"],
        opencode_core::normalize_path(&fixture.canonical_workspace())
    );
    assert_eq!(snapshot["mode"], "build");
    assert_eq!(snapshot["busy"], false);
    for key in [
        "workspace_path",
        "model_id",
        "mode",
        "busy",
        "session",
        "sessions",
        "messages",
        "models",
        "warnings",
    ] {
        assert!(snapshot.get(key).is_some(), "missing snapshot key `{key}`");
    }
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("anthropic")
            .expect("stored key")
            .as_deref(),
        Some("sk-ipc-setup-key")
    );

    // Key detection and configured model update on the next setup-info call.
    let info = invoke_ipc(&webview, "get_setup_info", json!({})).expect("get_setup_info after");
    assert_eq!(info["providers"][0]["key_source"], "stored");
    assert_eq!(info["configured_model"], CHEAP_MODEL);
    assert_eq!(info["preferred_provider"], "anthropic");

    // bootstrap now succeeds through the same IPC channel without a restart.
    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap after onboarding");
    assert_eq!(boot["model_id"], CHEAP_MODEL);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_setup_cancels_an_active_turn_and_opens_the_chosen_model() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("never delivered"), Duration::from_secs(2)),
        ScriptedTurn::new(text_turn("after setup")),
    ])
    .await;
    let fixture = SetupFixture::new(&provider.base_url);
    fixture
        .auth()
        .save_api_key("anthropic", "sk-ant-existing")
        .expect("seed stored key");
    std::fs::create_dir_all(&fixture.paths.global_config_dir).expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        format!("default_model = \"{TEST_MODEL}\"\n"),
    )
    .expect("write global config");
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = AppRuntime::start(fixture.options(), event_sink).await;

    // A turn is streaming when the user finishes onboarding.
    let busy = runtime.bootstrap().await.expect("startup with stored key");
    assert_eq!(busy.model_id, TEST_MODEL);
    runtime
        .send_prompt("cancel me")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    // complete_setup reuses the open_workspace transition: cancel + join the
    // active turn, then rebuild with the chosen model and open the workspace.
    let snapshot = runtime
        .complete_setup(
            "anthropic",
            CHEAP_MODEL,
            Some("sk-ant-new"),
            &fixture.workspace_arg(),
        )
        .await
        .expect("complete setup while a turn is running");
    assert_eq!(snapshot.model_id, CHEAP_MODEL);
    assert!(
        !snapshot.busy,
        "the cancelled turn must not leave the new runtime busy"
    );
    assert!(snapshot.session.is_none(), "the old session is detached");
    let events = sink.events();
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Cancelled,
                ..
            }
        )),
        "the active turn was cancelled"
    );
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("anthropic")
            .expect("stored key")
            .as_deref(),
        Some("sk-ant-new")
    );

    // The rebuilt runtime is fully usable: the next prompt runs on the new model.
    let sent = runtime
        .send_prompt("after setup")
        .await
        .expect("prompt after setup accepted");
    let finished = wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(idle.model_id, CHEAP_MODEL);
    let requests = provider.requests();
    assert!(
        requests.iter().any(|body| body.contains(CHEAP_MODEL)),
        "the follow-up turn uses the newly selected model"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// Composer menu (slash commands + @ workspace files) and /compact (T3.7)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composer_menu_lists_builtins_custom_commands_and_workspace_files() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("README.md", "# Demo workspace\n");
    std::fs::create_dir_all(fixture.workspace.join("src")).expect("create src dir");
    fixture.write_workspace_file("src/main.rs", "fn main() {}\n");
    let commands_dir = fixture.workspace.join(".opencode/commands");
    std::fs::create_dir_all(&commands_dir).expect("create commands dir");
    std::fs::write(
        commands_dir.join("review.md"),
        "---\ndescription: Review the pending diff\nargument-hint: <focus>\n---\nReview this diff carefully: $ARGUMENTS\n",
    )
    .expect("write custom command");

    let (runtime, _sink) = start_runtime(&fixture).await;
    let menu = runtime.composer_menu().await.expect("composer menu");
    assert!(
        menu.skills.is_empty(),
        "a workspace with no SKILL.md files lists no skills: {:?}",
        menu.skills
    );

    // Built-ins stay in palette order, then the custom command is appended.
    let names: Vec<&str> = menu
        .commands
        .iter()
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["plan", "build", "compact", "undo", "redo", "clear", "model", "sessions", "review"]
    );
    let builtins: Vec<_> = menu.commands.iter().filter(|c| c.builtin).collect();
    assert_eq!(builtins.len(), 8, "eight built-in commands");
    for command in &builtins {
        assert!(
            !command.description.trim().is_empty(),
            "built-in description missing: {command:?}"
        );
        assert_eq!(command.template, None, "built-ins carry no template");
        assert_eq!(command.hint, None, "built-ins carry no argument hint");
    }

    let review = menu
        .commands
        .iter()
        .find(|command| command.name == "review")
        .expect("custom command present");
    assert!(!review.builtin, "custom commands are not built in");
    assert_eq!(review.description, "Review the pending diff");
    assert_eq!(review.hint.as_deref(), Some("<focus>"));
    assert_eq!(
        review.template.as_deref(),
        Some("Review this diff carefully: $ARGUMENTS")
    );

    // Workspace files are normalized relative paths in sorted order; hidden
    // command files are never listed.
    for expected in ["README.md", "src/main.rs", "opencode.toml"] {
        assert!(
            menu.files.iter().any(|path| path == expected),
            "missing workspace file `{expected}` in {:?}",
            menu.files
        );
    }
    assert!(
        menu.files
            .iter()
            .all(|path| !path.contains(".opencode/") && !path.starts_with('.')),
        "hidden command files must stay out of @file listing: {:?}",
        menu.files
    );
    assert!(
        menu.files.windows(2).all(|pair| pair[0] <= pair[1]),
        "workspace files stay sorted: {:?}",
        menu.files
    );
    assert!(
        menu.files.len() <= opencode_tui::tui::completions::MAX_WORKSPACE_FILES,
        "workspace file list is capped"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composer_menu_lists_loaded_skills_with_scope_and_project_override() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let write_skill = |dir: &Path, markdown: &str| {
        std::fs::create_dir_all(dir).expect("create skill dir");
        std::fs::write(dir.join("SKILL.md"), markdown).expect("write SKILL.md");
    };

    // Global-only skill, a global skill the project overrides, and a
    // project-only skill. `.opencode/skills/.../SKILL.md` stays hidden from the
    // `@` workspace file listing.
    write_skill(
        &fixture.paths.global_skills_dir.join("commit-messages"),
        "---\nname: Commit Messages\ndescription: Draft conventional commit messages.\n---\nGLOBAL COMMIT BODY\n",
    );
    write_skill(
        &fixture.paths.global_skills_dir.join("shared"),
        "---\nname: Shared Global\ndescription: Global version.\n---\nGLOBAL SHARED BODY\n",
    );
    write_skill(
        &fixture.paths.project_skills_dir.join("release-notes"),
        "---\nname: Release Notes\ndescription: Write user-facing release notes.\n---\nPROJECT RELEASE BODY\n",
    );
    write_skill(
        &fixture.paths.project_skills_dir.join("shared"),
        "---\nname: Shared Project\ndescription: Project version wins.\n---\nPROJECT SHARED BODY\n",
    );

    let (runtime, _sink) = start_runtime(&fixture).await;
    let menu = runtime.composer_menu().await.expect("composer menu");

    let ids: Vec<&str> = menu.skills.iter().map(|skill| skill.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["commit-messages", "release-notes", "shared"],
        "skills are sorted by id and a same-id global skill is replaced, not duplicated"
    );
    let commit = &menu.skills[0];
    assert_eq!(commit.name, "Commit Messages");
    assert_eq!(
        commit.description.as_deref(),
        Some("Draft conventional commit messages.")
    );
    assert_eq!(commit.scope, "global");
    assert_eq!(
        commit.path,
        opencode_core::normalize_path(
            &fixture
                .paths
                .global_skills_dir
                .join("commit-messages/SKILL.md")
        ),
        "skill path is the normalized source SKILL.md path"
    );
    let release = &menu.skills[1];
    assert_eq!(release.name, "Release Notes");
    assert_eq!(
        release.description.as_deref(),
        Some("Write user-facing release notes.")
    );
    assert_eq!(release.scope, "project");
    assert_eq!(
        release.path,
        opencode_core::normalize_path(
            &fixture
                .paths
                .project_skills_dir
                .join("release-notes/SKILL.md")
        )
    );
    let shared = &menu.skills[2];
    assert_eq!(shared.name, "Shared Project");
    assert_eq!(shared.description.as_deref(), Some("Project version wins."));
    assert_eq!(shared.scope, "project");
    assert!(
        menu.skills.iter().all(|skill| !skill.path.contains("\\")),
        "skill paths use `/` separators: {:?}",
        menu.skills
    );
    assert!(
        menu.files
            .iter()
            .all(|path| !path.contains(".opencode/") && !path.starts_with('.')),
        "skill files stay out of the `@` file listing: {:?}",
        menu.files
    );

    // The skill loader is the last built-in tool before the desktop-only
    // `question` tool (T43), which `build_runtime` appends on desktop runtimes.
    let tools = runtime.active_tool_names().await;
    assert_eq!(
        tools
            .iter()
            .rev()
            .find(|name| name.as_str() != "question")
            .map(String::as_str),
        Some("skill"),
        "tools: {tools:?}"
    );
    assert_eq!(
        tools.iter().filter(|name| name.as_str() == "skill").count(),
        1,
        "exactly one skill tool: {tools:?}"
    );
    assert_eq!(
        tools
            .iter()
            .filter(|name| name.as_str() == "question")
            .count(),
        1,
        "exactly one desktop question tool: {tools:?}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_mentioning_a_skill_runs_the_skill_tool_after_read_permission() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(skill_tool_turn("release-notes")),
        ScriptedTurn::new(text_turn("Release notes drafted.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let skill_dir = fixture.workspace.join(".opencode/skills/release-notes");
    std::fs::create_dir_all(&skill_dir).expect("create project skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: Release Notes\ndescription: Write user-facing release notes.\n---\n# Workflow\n\nSKILL-BODY-MARKER: mention the release token.\n",
    )
    .expect("write project SKILL.md");

    let (runtime, sink) = start_runtime(&fixture).await;
    let accepted = runtime
        .send_prompt("@release-notes draft notes for this diff")
        .await
        .expect("prompt accepted");

    // The skill tool is gated by the read permission on its `skill:<id>` target.
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("skill permission requested");
    let request = match requested {
        AgentEvent::PermissionRequested { request } => request,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(request.action, PermissionAction::Read);
    assert_eq!(request.target, "skill:release-notes");
    let delivered = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply accepted");
    assert!(delivered, "decision delivered to the waiting skill call");

    let finished = wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 2, "skill tool step + final answer step");
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let requests = provider.requests();
    assert!(requests.len() >= 2, "expected at least two provider calls");
    let first = &requests[0];
    assert!(
        first.contains("## Available skills"),
        "system prompt lists available skills on the first request"
    );
    assert!(first.contains("<id>release-notes</id>"));
    assert!(first.contains("Write user-facing release notes."));
    assert!(
        first.contains("@release-notes draft notes for this diff"),
        "the mention token reaches the model as plain user text"
    );
    assert!(
        first.contains("`@<skill-id>`"),
        "the prompt tells the model that @mentions load via the skill tool"
    );
    assert!(
        !first.contains("SKILL-BODY-MARKER"),
        "the skill body is not auto-dumped into the prompt before the tool call"
    );
    let second = &requests[1];
    assert!(
        second.contains("SKILL-BODY-MARKER"),
        "the skill body reaches the model as the tool result"
    );
    assert!(
        second.contains("skill_content"),
        "the result uses the OpenCode-shaped skill_content block"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composer_menu_reports_an_unavailable_runtime_cleanly() {
    let fixture = WorkspaceFixture::without_auth("http://127.0.0.1:9");
    let (runtime, _sink) = start_runtime(&fixture).await;

    let error = runtime
        .composer_menu()
        .await
        .expect_err("no runtime yet must be a clean error, not a panic");
    assert!(
        error.contains("could not start its local runtime"),
        "clean startup error: {error}"
    );

    runtime.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_now_refuses_while_busy_and_without_a_session() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("never delivered"), Duration::from_secs(2)),
        ScriptedTurn::new(text_turn("Summary of the cancelled prompt.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let no_session = runtime
        .compact_now()
        .await
        .expect_err("no active session yet");
    assert_eq!(no_session, "Start a conversation before compacting.");

    let session = runtime.new_session().await.expect("new session");
    runtime
        .send_prompt("slow turn")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    let busy = runtime
        .compact_now()
        .await
        .expect_err("a running turn refuses compaction");
    assert_eq!(
        busy,
        "Cannot compact while a turn is running; wait for it to finish or cancel it."
    );

    // Cancelling the turn makes the same session compactable again; the busy
    // error must not leave the transition flag stuck.
    assert!(runtime.cancel_turn().await.expect("cancel signalled"));
    let finished = wait_for_turn_finished(&sink, session.session.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    // The cancelled turn persisted only the user prompt; the runner is rebuilt
    // when its cancellation token is spent, and a later compact call works.
    let compacted = runtime
        .compact_now()
        .await
        .expect("compaction after cancel is accepted");
    assert!(
        compacted,
        "the cancelled prompt is still history to summarize"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compact_now_summarizes_the_active_session_and_reports_nothing_after() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("Answer one.")),
        ScriptedTurn::new(text_turn("Compacted summary of the conversation.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let sent = runtime
        .send_prompt("Explain session persistence")
        .await
        .expect("prompt accepted");
    wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    // The detached title task runs after the turn; wait for it so it cannot
    // race the provider request counts below.
    wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::SessionUpdated { title: Some(_), .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("detached title updated the session");

    let compacted = runtime.compact_now().await.expect("compaction succeeds");
    assert!(compacted, "the first compaction writes a summary");

    let compacted_event = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::ContextCompacted { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("ContextCompacted event");
    match compacted_event {
        AgentEvent::ContextCompacted {
            session_id,
            summary,
            compacted_up_to_message_id,
        } => {
            assert_eq!(session_id, sent.session_id);
            assert_eq!(summary, "Compacted summary of the conversation.");
            assert!(compacted_up_to_message_id != uuid::Uuid::nil());
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let requests = provider.requests();
    assert!(
        requests
            .iter()
            .any(|body| body.contains("You summarize a coding assistant's conversation")),
        "compact_now sends one summarizer request"
    );

    // The compaction summary is persisted and surfaced by the next bootstrap.
    let snapshot = runtime
        .bootstrap()
        .await
        .expect("snapshot after compaction");
    let summary = snapshot
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            opencode_core::message::MessagePart::Compaction { summary, .. } => {
                Some(summary.clone())
            }
            _ => None,
        });
    assert_eq!(
        summary.as_deref(),
        Some("Compacted summary of the conversation.")
    );

    // Everything is covered now: no provider call and `false` for nothing to do.
    let requests_before = provider.request_count();
    let nothing = runtime
        .compact_now()
        .await
        .expect("second compaction succeeds");
    assert!(!nothing, "nothing left to compact reports false");
    assert_eq!(
        provider.request_count(),
        requests_before,
        "nothing-to-compact must not call the provider"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composer_and_compact_ipc_commands_are_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("README.md", "# IPC workspace\n");
    let commands_dir = fixture.workspace.join(".opencode/commands");
    std::fs::create_dir_all(&commands_dir).expect("create commands dir");
    std::fs::write(
        commands_dir.join("explain.md"),
        "---\ndescription: Explain a file\n---\nExplain $ARGUMENTS in detail.\n",
    )
    .expect("write custom command");
    let skill_dir = fixture.paths.project_skills_dir.join("ipc-skill");
    std::fs::create_dir_all(&skill_dir).expect("create skill dir");
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: IPC Skill\ndescription: Listed over IPC.\n---\nIPC-SKILL-BODY\n",
    )
    .expect("write project skill");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `get_composer_menu` (no args) → snake_case ComposerMenu with built-ins,
    // custom templates and workspace files.
    let menu = invoke_ipc(&webview, "get_composer_menu", json!({})).expect("get_composer_menu IPC");
    assert_eq!(menu["commands"][0]["name"], "plan");
    assert_eq!(menu["commands"][0]["builtin"], true);
    assert!(menu["commands"][0]["template"].is_null());
    assert!(menu["commands"][0]["hint"].is_null());
    assert!(
        menu["commands"][0]["description"]
            .as_str()
            .is_some_and(|description| !description.is_empty()),
        "built-in description: {menu}"
    );
    let custom = menu["commands"]
        .as_array()
        .expect("commands array")
        .iter()
        .find(|command| command["name"] == "explain")
        .expect("custom command over IPC");
    assert_eq!(custom["builtin"], false);
    assert_eq!(custom["description"], "Explain a file");
    assert_eq!(custom["template"], "Explain $ARGUMENTS in detail.");
    assert!(custom["hint"].is_null());
    let files = menu["files"].as_array().expect("files array");
    assert!(
        files.iter().any(|file| file == "README.md"),
        "workspace files over IPC: {files:?}"
    );
    assert!(
        files
            .iter()
            .all(|file| !file.as_str().unwrap_or_default().starts_with(".opencode/")),
        "hidden files stay out of the IPC file list: {files:?}"
    );
    let skills = menu["skills"].as_array().expect("skills array");
    assert_eq!(
        skills.len(),
        1,
        "loaded project skills are listed over IPC: {skills:?}"
    );
    assert_eq!(skills[0]["id"], "ipc-skill");
    assert_eq!(skills[0]["name"], "IPC Skill");
    assert_eq!(skills[0]["description"], "Listed over IPC.");
    assert_eq!(skills[0]["scope"], "project");
    assert!(
        skills[0]["path"]
            .as_str()
            .is_some_and(|path| path.ends_with("/ipc-skill/SKILL.md")),
        "skill path over IPC: {}",
        skills[0]["path"]
    );

    // `compact_now` is registered; without a session it rejects with the clean
    // documented message rather than an unknown-command error.
    let error = invoke_ipc(&webview, "compact_now", json!({}))
        .expect_err("no active session to compact over IPC");
    assert_eq!(
        error.as_str(),
        Some("Start a conversation before compacting.")
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_projects_ipc_command_is_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // The current workspace appears even before any session exists.
    let initial = invoke_ipc(&webview, "list_projects", json!({})).expect("list_projects IPC ok");
    let initial = initial.as_array().expect("projects array");
    assert_eq!(initial.len(), 1);
    assert!(
        initial[0]["path"]
            .as_str()
            .unwrap_or_default()
            .ends_with("/workspace"),
        "current workspace path: {initial:?}"
    );
    assert_eq!(initial[0]["name"], "workspace");
    assert_eq!(initial[0]["session_count"], 0);
    assert_eq!(initial[0]["updated_at"], 0);

    // A session in the current workspace is counted once; opening a second
    // workspace adds it behind the current project.
    invoke_ipc(&webview, "new_session", json!({})).expect("new_session IPC ok");
    let second = fixture.add_workspace("workspace-two");
    let opened = invoke_ipc(
        &webview,
        "open_workspace",
        json!({"path": second.to_string_lossy()}),
    )
    .expect("open_workspace IPC ok");
    let second_key = opened["workspace_path"]
        .as_str()
        .expect("second workspace path")
        .to_owned();
    invoke_ipc(&webview, "new_session", json!({})).expect("new_session IPC ok");

    let listed = invoke_ipc(&webview, "list_projects", json!({})).expect("list_projects IPC ok");
    let projects = listed.as_array().expect("projects array");
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["path"], second_key.as_str());
    assert_eq!(projects[0]["name"], "workspace-two");
    assert_eq!(projects[0]["session_count"], 1);
    assert!(
        projects[0]["updated_at"].as_i64().is_some_and(|ts| ts > 0),
        "updated_at is epoch milliseconds: {listed}"
    );
    let object = projects[0].as_object().expect("project object");
    assert_eq!(
        object.len(),
        4,
        "exactly the documented project fields: {object:?}"
    );
    for key in ["path", "name", "session_count", "updated_at"] {
        assert!(
            object.contains_key(key),
            "missing project key `{key}`: {object:?}"
        );
    }
    assert!(
        object.get("workspace_path").is_none(),
        "project DTO must not leak the session-only workspace_path key"
    );
    assert_eq!(projects[1]["name"], "workspace");
    assert_eq!(projects[1]["session_count"], 1);
    assert_ne!(projects[1]["path"], second_key.as_str());

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_and_cross_workspace_session_ipc_commands_are_registered_with_the_documented_wire_shape(
) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let a_created = invoke_ipc(&webview, "new_session", json!({})).expect("new A session");
    let a_id = a_created["session"]["id"]
        .as_str()
        .expect("A session id")
        .to_owned();
    let a_path = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap A")
        ["workspace_path"]
        .as_str()
        .expect("A path")
        .to_owned();

    let workspace_b = fixture.add_workspace("workspace-two");
    invoke_ipc(
        &webview,
        "open_workspace",
        json!({"path": workspace_b.to_string_lossy()}),
    )
    .expect("open B over IPC");
    let b_created = invoke_ipc(&webview, "new_session", json!({})).expect("new B session");
    let b_id = b_created["session"]["id"]
        .as_str()
        .expect("B session id")
        .to_owned();
    let b_path = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap B")
        ["workspace_path"]
        .as_str()
        .expect("B path")
        .to_owned();

    // `get_home_overview` (no args) → current workspace, projects + cross-workspace sessions.
    let overview =
        invoke_ipc(&webview, "get_home_overview", json!({})).expect("get_home_overview IPC ok");
    assert_eq!(overview["workspace_path"], b_path.as_str());
    let projects = overview["projects"].as_array().expect("overview projects");
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["path"], b_path.as_str());
    assert_eq!(projects[0]["session_count"], 1);
    assert_eq!(projects[1]["path"], a_path.as_str());
    assert_eq!(projects[1]["session_count"], 1);
    let sessions = overview["sessions"].as_array().expect("overview sessions");
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["id"], b_id.as_str());
    assert_eq!(sessions[0]["workspace_path"], b_path.as_str());
    assert_eq!(sessions[1]["id"], a_id.as_str());
    assert_eq!(sessions[1]["workspace_path"], a_path.as_str());
    assert!(sessions[0]["parent_id"].is_null());
    let object = sessions[0].as_object().expect("home session object");
    assert_eq!(
        object.len(),
        8,
        "exactly the documented home-session fields: {object:?}"
    );
    for key in [
        "id",
        "parent_id",
        "title",
        "mode",
        "model_id",
        "workspace_path",
        "created_at",
        "updated_at",
    ] {
        assert!(
            object.contains_key(key),
            "missing home-session key `{key}`: {object:?}"
        );
    }

    // `open_session_anywhere` takes camelCase `{ sessionId }` and resolves with a
    // ready WorkspaceSnapshot on the session's workspace.
    let opened = invoke_ipc(
        &webview,
        "open_session_anywhere",
        json!({"sessionId": a_id}),
    )
    .expect("open_session_anywhere IPC ok");
    assert_eq!(opened["workspace_path"], a_path.as_str());
    assert_eq!(opened["session"]["id"], a_id.as_str());
    assert_eq!(opened["sessions"].as_array().map(Vec::len), Some(1));

    // Unknown id rejects cleanly across IPC and keeps the current workspace.
    let missing = invoke_ipc(
        &webview,
        "open_session_anywhere",
        json!({"sessionId": Uuid::new_v4().to_string()}),
    )
    .expect_err("unknown session id over IPC");
    assert!(
        missing
            .as_str()
            .unwrap_or_default()
            .contains("was not found"),
        "clean error payload: {missing}"
    );
    let after =
        invoke_ipc(&webview, "get_home_overview", json!({})).expect("get_home_overview after open");
    assert_eq!(after["workspace_path"], a_path.as_str());
    assert_eq!(after["projects"][0]["path"], a_path.as_str());
    // Sessions stay cross-workspace and newest-first: B's newer thread, then A's.
    let after_sessions = after["sessions"].as_array().expect("sessions after open");
    assert_eq!(after_sessions.len(), 2);
    assert_eq!(after_sessions[0]["id"], b_id.as_str());
    assert_eq!(after_sessions[1]["id"], a_id.as_str());

    // Tauri's default argument renaming is camelCase: snake_case is rejected.
    let wrong_case = invoke_ipc(
        &webview,
        "open_session_anywhere",
        json!({"session_id": b_id}),
    )
    .expect_err("snake_case session_id is not the JS invoke contract");
    assert!(
        wrong_case.is_string() || wrong_case.is_object(),
        "unexpected IPC error payload: {wrong_case}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_and_export_ipc_commands_are_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // No active session: export rejects cleanly over IPC.
    let no_session = invoke_ipc(&webview, "export_session_json", json!({}))
        .expect_err("export without a session over IPC");
    assert!(
        no_session
            .as_str()
            .unwrap_or_default()
            .contains("Start a conversation before exporting."),
        "clean no-session error: {no_session}"
    );

    let created = invoke_ipc(&webview, "new_session", json!({})).expect("new session");
    let session_id = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();

    // `rename_session` takes `{ title }` and resolves with the ready snapshot.
    let renamed = invoke_ipc(
        &webview,
        "rename_session",
        json!({"title": "  Renamed over IPC  "}),
    )
    .expect("rename over IPC");
    assert_eq!(renamed["session"]["id"], session_id.as_str());
    assert_eq!(renamed["session"]["title"], "Renamed over IPC");
    assert_eq!(renamed["sessions"][0]["title"], "Renamed over IPC");
    for key in [
        "workspace_path",
        "model_id",
        "mode",
        "busy",
        "session",
        "sessions",
        "messages",
        "models",
        "warnings",
    ] {
        assert!(
            renamed.get(key).is_some(),
            "snapshot missing `{key}`: {renamed}"
        );
    }
    assert!(renamed["messages"].is_array());

    // Inline validation errors reject cleanly and leave the title untouched.
    let empty = invoke_ipc(&webview, "rename_session", json!({"title": "   "}))
        .expect_err("empty title over IPC");
    assert!(
        empty
            .as_str()
            .unwrap_or_default()
            .contains("Session title cannot be empty."),
        "empty-title payload: {empty}"
    );
    let too_long = "x".repeat(crate::app::SESSION_TITLE_MAX_CHARS + 1);
    let long = invoke_ipc(&webview, "rename_session", json!({"title": too_long}))
        .expect_err("over-long title over IPC");
    assert!(
        long.as_str()
            .unwrap_or_default()
            .contains("120 characters or fewer"),
        "long-title payload: {long}"
    );
    let still = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap after rejects");
    assert_eq!(still["session"]["title"], "Renamed over IPC");

    // `export_session_json` returns a pretty JSON *string* with the exact shape.
    let exported = invoke_ipc(&webview, "export_session_json", json!({})).expect("export over IPC");
    let json_text = exported
        .as_str()
        .expect("export IPC resolves to a JSON string");
    assert!(
        json_text.contains("\n  \"session\": {"),
        "pretty: {json_text}"
    );
    let parsed: serde_json::Value = serde_json::from_str(json_text).expect("parse exported JSON");
    let object = parsed.as_object().expect("exported object");
    assert_eq!(object.len(), 3, "exact export keys: {object:?}");
    assert!(object.contains_key("session"));
    assert!(object.contains_key("workspace_path"));
    assert!(object.contains_key("messages"));
    assert_eq!(parsed["session"]["id"], session_id.as_str());
    assert_eq!(parsed["session"]["title"], "Renamed over IPC");
    assert_eq!(parsed["workspace_path"], still["workspace_path"]);
    assert!(parsed["messages"].is_array());

    // `export_session_json` also accepts an explicit workspace session id, and
    // the wire shape for the active export (no argument) is unchanged.
    let targeted = invoke_ipc(
        &webview,
        "export_session_json",
        json!({"sessionId": session_id}),
    )
    .expect("targeted export over IPC");
    assert_eq!(
        targeted.as_str(),
        Some(json_text),
        "explicit active id matches the default export"
    );
    let bad_id = invoke_ipc(
        &webview,
        "export_session_json",
        json!({"sessionId": "not-a-uuid"}),
    )
    .expect_err("malformed export id over IPC");
    assert!(
        bad_id
            .as_str()
            .unwrap_or_default()
            .contains("invalid session id"),
        "malformed-id payload: {bad_id}"
    );

    // `write_session_export` persists the payload and resolves with the final
    // path (`.json` appended when the save picker omitted the extension).
    let export_dir = TempDir::new().expect("temp export dir");
    let chosen = export_dir.path().join("ipc-export");
    let chosen_str = chosen.to_str().expect("utf-8 path").to_owned();
    let saved = invoke_ipc(
        &webview,
        "write_session_export",
        json!({"path": chosen_str, "json": json_text}),
    )
    .expect("write export over IPC");
    let saved_path = saved.as_str().expect("saved path string").to_owned();
    assert_eq!(
        PathBuf::from(&saved_path),
        export_dir.path().join("ipc-export.json")
    );
    let written = std::fs::read_to_string(&saved_path).expect("read written export");
    assert_eq!(written, json_text);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&written).expect("written export parses"),
        parsed
    );

    // T58: `import_session_file` reads the exported absolute `.json` file and
    // opens a brand-new session in the current workspace; the source file is
    // never modified and the imported transcript keeps the stored messages.
    let source_message_count = parsed["messages"].as_array().map(Vec::len).unwrap_or(0);
    let imported = invoke_ipc(&webview, "import_session_file", json!({"path": saved_path}))
        .expect("import_session_file over IPC");
    let imported_id = imported["session"]["id"]
        .as_str()
        .expect("imported session id")
        .to_owned();
    assert_ne!(imported_id, session_id, "import creates a new session id");
    assert_eq!(imported["session"]["title"], "Renamed over IPC");
    assert_eq!(imported["workspace_path"], still["workspace_path"]);
    assert_eq!(
        imported["messages"].as_array().map(Vec::len),
        Some(source_message_count),
        "imported transcript keeps every message"
    );
    assert_eq!(imported["sessions"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        std::fs::read_to_string(&saved_path).expect("export file still readable"),
        json_text,
        "import never writes to the selected file"
    );
    let relative_import = invoke_ipc(
        &webview,
        "import_session_file",
        json!({"path": "relative.json"}),
    )
    .expect_err("relative import path over IPC");
    assert!(
        relative_import
            .as_str()
            .unwrap_or_default()
            .contains("absolute path"),
        "relative-import payload: {relative_import}"
    );

    // Invalid paths and payloads reject cleanly over IPC and leave the file alone.
    let relative = invoke_ipc(
        &webview,
        "write_session_export",
        json!({"path": "relative.json", "json": json_text}),
    )
    .expect_err("relative export path over IPC");
    assert!(
        relative.as_str().unwrap_or_default().contains("absolute"),
        "relative-path payload: {relative}"
    );
    let bad_json = invoke_ipc(
        &webview,
        "write_session_export",
        json!({"path": saved_path, "json": "not json"}),
    )
    .expect_err("invalid export payload over IPC");
    assert!(
        bad_json
            .as_str()
            .unwrap_or_default()
            .contains("not valid JSON"),
        "invalid-payload error: {bad_json}"
    );
    assert_eq!(
        std::fs::read_to_string(&saved_path).expect("read export after rejected writes"),
        json_text
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_reasoning_effort_ipc_command_is_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    enable_reasoning_catalog(&fixture, &provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");
    invoke_ipc(&webview, "new_session", json!({})).expect("new session");

    // Default snapshot exposes the documented fields + variants.
    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap");
    assert!(boot["reasoning_effort"].is_null());
    let boot_variants = boot["reasoning_variants"]
        .as_array()
        .expect("snapshot variants");
    assert_eq!(boot_variants.len(), 6);
    assert_eq!(
        boot_variants
            .iter()
            .map(|v| v["id"].as_str().unwrap_or(""))
            .collect::<Vec<_>>(),
        vec!["default", "low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        boot_variants
            .iter()
            .map(|v| v["label"].as_str().unwrap_or(""))
            .collect::<Vec<_>>(),
        vec!["Default", "Low", "Medium", "High", "XHigh", "Max"]
    );
    let model_obj = boot["models"][0].as_object().expect("model object");
    assert!(
        model_obj.contains_key("reasoning_variants"),
        "ModelDto exposes per-model variants: {model_obj:?}"
    );

    // `set_reasoning_effort` takes `{ effort: "max" | null }` and returns a ready snapshot.
    let selected = invoke_ipc(&webview, "set_reasoning_effort", json!({"effort": "max"}))
        .expect("set max over IPC");
    assert_eq!(selected["reasoning_effort"], "max");
    assert_eq!(selected["model_id"], TEST_MODEL);
    assert_eq!(
        selected["reasoning_variants"].as_array().map(Vec::len),
        Some(6)
    );
    for key in [
        "workspace_path",
        "model_id",
        "mode",
        "busy",
        "session",
        "sessions",
        "messages",
        "models",
        "warnings",
    ] {
        assert!(selected.get(key).is_some(), "snapshot missing `{key}`");
    }
    let xhigh = invoke_ipc(&webview, "set_reasoning_effort", json!({"effort": "xhigh"}))
        .expect("set xhigh over IPC");
    assert_eq!(xhigh["reasoning_effort"], "xhigh");
    let cleared = invoke_ipc(&webview, "set_reasoning_effort", json!({"effort": null}))
        .expect("clear variant over IPC");
    assert!(cleared["reasoning_effort"].is_null());
    let cleared_default = invoke_ipc(
        &webview,
        "set_reasoning_effort",
        json!({"effort": "default"}),
    )
    .expect("default sentinel over IPC");
    assert!(cleared_default["reasoning_effort"].is_null());

    // Unknown and unsupported variants reject cleanly without changing state.
    let unknown = invoke_ipc(&webview, "set_reasoning_effort", json!({"effort": "turbo"}))
        .expect_err("unknown effort over IPC");
    assert!(
        unknown
            .as_str()
            .unwrap_or_default()
            .contains("unknown reasoning effort `turbo`"),
        "{unknown}"
    );
    let unsupported = invoke_ipc(
        &webview,
        "set_reasoning_effort",
        json!({"effort": "minimal"}),
    )
    .expect_err("minimal effort over IPC");
    assert!(
        unsupported
            .as_str()
            .unwrap_or_default()
            .contains("not supported by model"),
        "{unsupported}"
    );
    let unchanged = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap after errors");
    assert!(unchanged["reasoning_effort"].is_null());
    // Missing `effort` is treated as Default (clean no-op here).
    let missing = invoke_ipc(&webview, "set_reasoning_effort", json!({}))
        .expect("missing effort maps to default");
    assert!(missing["reasoning_effort"].is_null());

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_delete_and_workspace_relative_path_ipc_commands_are_registered_with_the_documented_wire_shape(
) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let created = invoke_ipc(&webview, "new_session", json!({})).expect("new session");
    let source_id = created["session"]["id"]
        .as_str()
        .expect("source id")
        .to_owned();
    invoke_ipc(&webview, "rename_session", json!({"title": "IPC source"})).expect("rename source");
    let repository = opencode_storage::repository::SqliteRepository::open(
        fixture
            .paths
            .data_dir
            .join(opencode_tui::runtime::DB_FILENAME),
    )
    .expect("open repo");
    repository
        .append_message(&Message {
            id: Uuid::new_v4(),
            session_id: Uuid::parse_str(&source_id).expect("uuid"),
            role: Role::User,
            parts: vec![MessagePart::Text {
                text: "Fork this message".to_owned(),
            }],
            created_at: 1_700_000_000_000,
        })
        .expect("append source message");
    drop(repository);

    // `fork_session` takes optional camelCase `sessionId` and resolves with a
    // ready snapshot whose active session is the new fork (fresh id + history).
    let forked = invoke_ipc(&webview, "fork_session", json!({"sessionId": source_id}))
        .expect("fork_session IPC ok");
    let fork_id = forked["session"]["id"]
        .as_str()
        .expect("fork id")
        .to_owned();
    assert_ne!(fork_id, source_id);
    assert_eq!(forked["session"]["title"], "IPC source (fork)");
    assert_eq!(forked["session"]["parent_id"], Value::Null);
    assert_eq!(forked["messages"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        forked["messages"][0]["parts"][0]["text"],
        "Fork this message"
    );
    assert_eq!(forked["sessions"].as_array().map(Vec::len), Some(2));
    for key in [
        "workspace_path",
        "model_id",
        "mode",
        "reasoning_effort",
        "reasoning_variants",
        "busy",
        "session",
        "sessions",
        "messages",
        "models",
        "warnings",
    ] {
        assert!(forked.get(key).is_some(), "snapshot missing `{key}`");
    }

    // Forking the active session via `{}` works and is a second independent fork.
    let second_fork = invoke_ipc(&webview, "fork_session", json!({})).expect("fork active IPC ok");
    let second_id = second_fork["session"]["id"]
        .as_str()
        .expect("second fork id")
        .to_owned();
    assert_ne!(second_id, fork_id);
    assert_eq!(second_fork["session"]["title"], "IPC source (fork) (fork)");
    assert_eq!(second_fork["messages"].as_array().map(Vec::len), Some(1));
    assert_eq!(second_fork["sessions"].as_array().map(Vec::len), Some(3));

    // `delete_session` takes `{ sessionId }`: non-active delete keeps the active fork.
    let after_non_active = invoke_ipc(&webview, "delete_session", json!({"sessionId": fork_id}))
        .expect("delete non-active over IPC");
    assert_eq!(after_non_active["session"]["id"], second_id.as_str());
    assert_eq!(
        after_non_active["sessions"].as_array().map(Vec::len),
        Some(2)
    );
    assert!(after_non_active["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .all(|session| session["id"] != fork_id.as_str()));

    // Active delete activates the newest remaining top-level thread (source).
    let after_active = invoke_ipc(&webview, "delete_session", json!({"sessionId": second_id}))
        .expect("delete active over IPC");
    assert_eq!(after_active["session"]["id"], source_id.as_str());
    assert_eq!(after_active["sessions"].as_array().map(Vec::len), Some(1));
    assert_eq!(after_active["messages"].as_array().map(Vec::len), Some(1));

    // Deleting the last session clears to the clean new-thread snapshot.
    let empty = invoke_ipc(&webview, "delete_session", json!({"sessionId": source_id}))
        .expect("delete last over IPC");
    assert!(empty["session"].is_null());
    assert_eq!(empty["sessions"].as_array().map(Vec::len), Some(0));
    assert_eq!(empty["messages"].as_array().map(Vec::len), Some(0));
    assert_eq!(empty["busy"], false);

    // Unknown / malformed ids are clean IPC errors; camelCase is the contract.
    let unknown = invoke_ipc(
        &webview,
        "delete_session",
        json!({"sessionId": Uuid::new_v4().to_string()}),
    )
    .expect_err("unknown delete id");
    assert!(
        unknown
            .as_str()
            .unwrap_or_default()
            .contains("was not found"),
        "{unknown}"
    );
    let malformed = invoke_ipc(&webview, "fork_session", json!({"sessionId": "nope"}))
        .expect_err("malformed fork id");
    assert!(
        malformed
            .as_str()
            .unwrap_or_default()
            .contains("invalid session id"),
        "{malformed}"
    );
    let wrong_case = invoke_ipc(&webview, "delete_session", json!({"session_id": source_id}))
        .expect_err("snake_case session_id is not the JS invoke contract");
    assert!(wrong_case.is_string() || wrong_case.is_object());

    // `workspace_relative_path` takes `{ path }` and returns the normalized
    // workspace-relative path; outside paths reject cleanly.
    let inside_file = fixture.workspace.join("attach-me.txt");
    std::fs::write(&inside_file, "hello").expect("write attach file");
    let relative = invoke_ipc(
        &webview,
        "workspace_relative_path",
        json!({"path": inside_file.to_string_lossy()}),
    )
    .expect("workspace_relative_path inside IPC ok");
    assert_eq!(relative, "attach-me.txt");
    let outside_dir = TempDir::new().expect("outside temp dir");
    let outside_file = outside_dir.path().join("outside.txt");
    std::fs::write(&outside_file, "nope").expect("write outside file");
    let outside = invoke_ipc(
        &webview,
        "workspace_relative_path",
        json!({"path": outside_file.to_string_lossy()}),
    )
    .expect_err("outside path over IPC");
    assert!(
        outside
            .as_str()
            .unwrap_or_default()
            .contains("outside the workspace"),
        "{outside}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_overview_reports_loaded_custom_agents_without_leaking_prompt_bodies() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let project_agents = fixture.workspace.join(".opencode").join("agents");
    std::fs::create_dir_all(&project_agents).expect("create project agents dir");
    std::fs::write(
        project_agents.join("reviewer.md"),
        "---\ndescription: Project reviewer\ntools: read, glob, grep\ntemperature: 0.2\n---\nReview only. Secret body marker.\n",
    )
    .expect("write reviewer agent");
    std::fs::write(
        project_agents.join("writer.md"),
        "---\ndescription: Writes files\nmodel: test-model\n---\nWrite. Secret writer body.\n",
    )
    .expect("write writer agent");
    std::fs::write(
        project_agents.join("primary.md"),
        "---\ndescription: Primary agent\nmode: primary\n---\nPrimary. Secret primary body.\n",
    )
    .expect("write primary agent");
    std::fs::create_dir_all(&fixture.paths.global_agents_dir).expect("create global agents dir");
    std::fs::write(
        fixture.paths.global_agents_dir.join("global-only.md"),
        "---\ndescription: Global helper\ntools:\n  write: false\n  bash: false\n---\nHelp. Secret global body.\n",
    )
    .expect("write global agent");

    let (runtime, _sink) = start_runtime(&fixture).await;
    let overview = runtime
        .settings_overview()
        .await
        .expect("settings overview");
    let names: Vec<&str> = overview
        .custom_agents
        .iter()
        .map(|agent| agent.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["global-only", "primary", "reviewer", "writer"],
        "sorted by name; T65 primary-mode definitions are loaded, not skipped"
    );

    let reviewer = overview
        .custom_agents
        .iter()
        .find(|agent| agent.name == "reviewer")
        .expect("reviewer listed");
    assert_eq!(reviewer.description, "Project reviewer");
    assert_eq!(reviewer.scope, "project");
    assert_eq!(reviewer.mode, "all", "missing mode defaults to all");
    assert_eq!(reviewer.model, None, "missing model is shown as Automatic");
    assert_eq!(reviewer.tools, "Only: read, glob, grep");

    let primary = overview
        .custom_agents
        .iter()
        .find(|agent| agent.name == "primary")
        .expect("primary listed (T65)");
    assert_eq!(primary.description, "Primary agent");
    assert_eq!(primary.scope, "project");
    assert_eq!(primary.mode, "primary");
    assert_eq!(primary.model, None, "missing model is shown as Automatic");
    assert_eq!(primary.tools, "Full toolset except subagent");

    let writer = overview
        .custom_agents
        .iter()
        .find(|agent| agent.name == "writer")
        .expect("writer listed");
    assert_eq!(writer.scope, "project");
    assert_eq!(writer.mode, "all");
    assert_eq!(writer.model.as_deref(), Some("test-model"));
    assert_eq!(writer.tools, "Full toolset except subagent");

    let global_only = overview
        .custom_agents
        .iter()
        .find(|agent| agent.name == "global-only")
        .expect("global-only listed");
    assert_eq!(global_only.scope, "global");
    assert_eq!(global_only.tools, "All except: write, bash");

    // T65: primary mode loads as a selectable main-chat agent with no skip
    // notice; only genuinely invalid definitions produce notices.
    assert!(
        overview.custom_agent_notices.is_empty(),
        "primary mode is supported; unexpected notices: {:?}",
        overview.custom_agent_notices
    );

    // The read-only overview never exposes the system-prompt bodies.
    let wire = serde_json::to_string(&overview).expect("serialize overview");
    for secret in [
        "Review only. Secret body marker.",
        "Write. Secret writer body.",
        "Primary. Secret primary body.",
        "Help. Secret global body.",
    ] {
        assert!(!wire.contains(secret), "prompt body leaked: {secret}");
    }
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_overview_and_set_permission_ipc_commands_are_registered_with_the_documented_wire_shape(
) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    seed_settings_global_config(&fixture);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `get_settings_overview` (no args): config path + 8 permissions + 2 global MCP
    // servers + the T79 custom-command rows/notices.
    let overview = invoke_ipc(&webview, "get_settings_overview", json!({}))
        .expect("get_settings_overview IPC ok");
    let object = overview.as_object().expect("overview object");
    assert_eq!(object.len(), 10, "exact overview keys: {object:?}");
    assert!(object.contains_key("config_path"));
    assert!(object.contains_key("title_model"));
    assert!(object.contains_key("subagent_model"));
    assert!(object.contains_key("general_model"));
    assert!(object.contains_key("custom_agents"));
    assert!(object.contains_key("custom_agent_notices"));
    assert!(object.contains_key("permissions"));
    assert!(object.contains_key("mcp_servers"));
    assert!(object.contains_key("custom_commands"));
    assert!(object.contains_key("custom_command_notices"));
    assert_eq!(
        overview["custom_commands"],
        json!([]),
        "no custom command files in this workspace yields an empty list"
    );
    assert_eq!(
        overview["custom_command_notices"],
        json!([]),
        "no skipped command files yields no notices"
    );
    assert!(
        overview["title_model"].is_null(),
        "missing title_model is Automatic"
    );
    assert!(
        overview["subagent_model"].is_null(),
        "missing [agents.explore] model is Automatic"
    );
    assert!(
        overview["general_model"].is_null(),
        "missing [agents.general] model is Automatic"
    );
    assert_eq!(
        overview["custom_agents"],
        json!([]),
        "no agent definitions in this workspace yields an empty list"
    );
    assert_eq!(
        overview["custom_agent_notices"],
        json!([]),
        "no skipped definitions yields no notices"
    );
    let config_path = overview["config_path"].as_str().expect("config path");
    assert!(config_path.ends_with("config.toml"), "{config_path}");
    let permissions = overview["permissions"]
        .as_array()
        .expect("permissions array");
    assert_eq!(permissions.len(), 9);
    let edit = permissions
        .iter()
        .find(|row| row["action"] == "edit")
        .expect("edit row");
    assert_eq!(edit["effect"], "allow");
    let edit_keys = edit.as_object().expect("edit row object");
    assert_eq!(
        edit_keys.len(),
        5,
        "exact permission row keys: {edit_keys:?}"
    );
    for key in [
        "action",
        "effect",
        "has_pattern_rules",
        "pattern_count",
        "rules",
    ] {
        assert!(
            edit_keys.contains_key(key),
            "missing permission key `{key}`"
        );
    }
    assert_eq!(edit["rules"], json!([]));
    let glob = permissions
        .iter()
        .find(|row| row["action"] == "glob")
        .expect("glob row");
    assert_eq!(glob["effect"], "deny");
    assert_eq!(glob["has_pattern_rules"], true);
    assert_eq!(glob["pattern_count"], 1);
    assert_eq!(
        glob["rules"],
        json!([{"action": "glob", "pattern": "**/*.rs", "effect": "deny"}]),
        "pattern rules use the documented snake_case wire shape"
    );
    let mcp = overview["mcp_servers"].as_array().expect("mcp array");
    assert_eq!(mcp.len(), 2);
    let names: Vec<&str> = mcp.iter().filter_map(|row| row["name"].as_str()).collect();
    assert_eq!(
        names,
        vec!["demo", "remote"],
        "global only, project_only absent"
    );
    let demo_keys = mcp[0].as_object().expect("mcp row object");
    assert_eq!(
        demo_keys.len(),
        18,
        "exact mcp row keys (no env/header values): {demo_keys:?}"
    );
    for key in [
        "name",
        "transport",
        "summary",
        "enabled",
        "command",
        "args",
        "url",
        "env_keys",
        "header_keys",
        "connected",
        "tool_count",
        "prompt_count",
        "resource_count",
        "resource_template_count",
        "has_instructions",
        // T67 OAuth auth state + secret-free settings.
        "auth",
        "auth_message",
        "oauth",
    ] {
        assert!(demo_keys.contains_key(key), "missing mcp key `{key}`");
    }
    assert_eq!(demo_keys["auth"], "none", "stdio server has no OAuth");
    assert_eq!(demo_keys["auth_message"], serde_json::Value::Null);
    assert_eq!(
        demo_keys["oauth"],
        json!({
            "enabled": true,
            "configured": false,
            "client_id": null,
            "has_client_secret": false,
            "scope": null,
            "redirect_uri": null,
            "auth_server_metadata_url": null,
        }),
        "secret-free OAuth settings shape"
    );
    assert_eq!(
        demo_keys["connected"], false,
        "fixture server is not connected"
    );
    assert_eq!(demo_keys["tool_count"], 0);
    assert_eq!(demo_keys["prompt_count"], 0);
    assert_eq!(demo_keys["resource_count"], 0);
    assert_eq!(demo_keys["resource_template_count"], 0);
    assert_eq!(demo_keys["has_instructions"], false);
    assert_eq!(demo_keys["command"], "demo-mcp");
    assert_eq!(demo_keys["args"], json!(["--stdio", "--verbose"]));
    assert_eq!(demo_keys["env_keys"], json!(["DEMO_SECRET"]));
    assert_eq!(mcp[1]["header_keys"], json!(["Authorization"]));
    let raw_overview = overview.to_string();
    for secret in ["super-secret", "project_only", "project-mcp"] {
        assert!(
            !raw_overview.contains(secret),
            "IPC overview leaked `{secret}`: {raw_overview}"
        );
    }

    // `set_permission` takes `{ action, effect }`, persists globally, applies live
    // and resolves with the refreshed overview.
    let updated = invoke_ipc(
        &webview,
        "set_permission",
        json!({"action": "edit", "effect": "deny"}),
    )
    .expect("set_permission IPC ok");
    let edit_after = updated["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .find(|row| row["action"] == "edit")
        .expect("edit row");
    assert_eq!(edit_after["effect"], "deny");
    let read_after = updated["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .find(|row| row["action"] == "read")
        .expect("read row");
    assert_eq!(read_after["effect"], "allow", "other actions preserved");
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw.get("permissions")
            .and_then(toml::Value::as_table)
            .and_then(|p| p.get("edit"))
            .and_then(toml::Value::as_str),
        Some("deny")
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high"),
        "reasoning_effort preserved"
    );

    // Invalid action/effect reject cleanly and leave the overview unchanged.
    let bad_action = invoke_ipc(
        &webview,
        "set_permission",
        json!({"action": "plugin", "effect": "allow"}),
    )
    .expect_err("invalid action over IPC");
    assert!(
        bad_action
            .as_str()
            .unwrap_or_default()
            .contains("unknown permission action"),
        "{bad_action}"
    );
    let bad_effect = invoke_ipc(
        &webview,
        "set_permission",
        json!({"action": "edit", "effect": "always"}),
    )
    .expect_err("invalid effect over IPC");
    assert!(
        bad_effect
            .as_str()
            .unwrap_or_default()
            .contains("unknown permission effect"),
        "{bad_effect}"
    );
    let after_errors =
        invoke_ipc(&webview, "get_settings_overview", json!({})).expect("overview after errors");
    let edit_still = after_errors["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .find(|row| row["action"] == "edit")
        .expect("edit row");
    assert_eq!(edit_still["effect"], "deny");

    // T19: pattern-rule commands over IPC: add converts the string shorthand
    // into a catch-all + pattern table, invalid input rejects cleanly, and
    // remove deletes only the matching rule.
    let added = invoke_ipc(
        &webview,
        "add_permission_rule",
        json!({"action": "shell", "pattern": "git *", "effect": "allow"}),
    )
    .expect("add_permission_rule IPC ok");
    let shell = added["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .find(|row| row["action"] == "shell")
        .expect("shell row");
    assert_eq!(shell["effect"], "ask");
    assert_eq!(shell["has_pattern_rules"], true);
    assert_eq!(shell["pattern_count"], 2);
    assert_eq!(
        shell["rules"],
        json!([
            {"action": "shell", "pattern": "*", "effect": "ask"},
            {"action": "shell", "pattern": "git *", "effect": "allow"}
        ]),
        "engine order: catch-all first, specific git rule last"
    );
    let bad_pattern = invoke_ipc(
        &webview,
        "add_permission_rule",
        json!({"action": "shell", "pattern": "[", "effect": "allow"}),
    )
    .expect_err("invalid glob over IPC");
    assert!(
        bad_pattern.as_str().unwrap_or_default().contains("pattern"),
        "{bad_pattern}"
    );
    let bad_rule_action = invoke_ipc(
        &webview,
        "add_permission_rule",
        json!({"action": "plugin", "pattern": "git *", "effect": "allow"}),
    )
    .expect_err("invalid rule action over IPC");
    assert!(
        bad_rule_action
            .as_str()
            .unwrap_or_default()
            .contains("unknown permission action"),
        "{bad_rule_action}"
    );
    let bad_rule_effect = invoke_ipc(
        &webview,
        "add_permission_rule",
        json!({"action": "shell", "pattern": "git *", "effect": "always"}),
    )
    .expect_err("invalid rule effect over IPC");
    assert!(
        bad_rule_effect
            .as_str()
            .unwrap_or_default()
            .contains("unknown permission effect"),
        "{bad_rule_effect}"
    );
    let removed = invoke_ipc(
        &webview,
        "remove_permission_rule",
        json!({"action": "shell", "pattern": "git *", "effect": "allow"}),
    )
    .expect("remove_permission_rule IPC ok");
    let shell_after = removed["permissions"]
        .as_array()
        .expect("permissions")
        .iter()
        .find(|row| row["action"] == "shell")
        .expect("shell row");
    assert_eq!(
        shell_after["rules"],
        json!([{"action": "shell", "pattern": "*", "effect": "ask"}])
    );
    let stale_remove = invoke_ipc(
        &webview,
        "remove_permission_rule",
        json!({"action": "shell", "pattern": "git *", "effect": "allow"}),
    )
    .expect_err("stale remove over IPC");
    assert!(
        stale_remove
            .as_str()
            .unwrap_or_default()
            .contains("was not found"),
        "{stale_remove}"
    );
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    let shell_table = raw
        .get("permissions")
        .and_then(toml::Value::as_table)
        .and_then(|p| p.get("shell"))
        .and_then(toml::Value::as_table)
        .expect("shell pattern table");
    assert_eq!(
        shell_table.get("*").and_then(toml::Value::as_str),
        Some("ask")
    );
    assert!(!shell_table.contains_key("git *"));

    // T19: title-generation model over IPC: a catalog model persists globally,
    // unknown ids reject without changing anything, null restores Automatic.
    let title_set = invoke_ipc(&webview, "set_title_model", json!({"model": "cheap-model"}))
        .expect("set_title_model IPC ok");
    assert_eq!(title_set["title_model"], "cheap-model");
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw.get("title_model").and_then(toml::Value::as_str),
        Some("cheap-model")
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high"),
        "title model write preserves other keys"
    );
    let ghost = invoke_ipc(&webview, "set_title_model", json!({"model": "ghost-model"}))
        .expect_err("unknown title model over IPC");
    assert!(
        ghost
            .as_str()
            .unwrap_or_default()
            .contains("unknown title-generation model `ghost-model`"),
        "{ghost}"
    );
    let still_set =
        invoke_ipc(&webview, "get_settings_overview", json!({})).expect("overview after bad set");
    assert_eq!(
        still_set["title_model"], "cheap-model",
        "failed title-model set leaves the overview unchanged"
    );
    let automatic = invoke_ipc(&webview, "set_title_model", json!({"model": null}))
        .expect("set automatic IPC ok");
    assert!(automatic["title_model"].is_null());
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert!(
        raw.get("title_model").is_none(),
        "Automatic removes the title_model key"
    );

    // T41: subagent (Explore) model over IPC: a catalog model persists into
    // `[agents.explore] model` globally, unknown ids reject without changing
    // anything, null restores Automatic and the project config is untouched.
    let project_before = std::fs::read_to_string(&fixture.paths.project_config)
        .expect("read project config before subagent IPC");
    let subagent_set = invoke_ipc(
        &webview,
        "set_subagent_model",
        json!({"model": "cheap-model"}),
    )
    .expect("set_subagent_model IPC ok");
    assert_eq!(subagent_set["subagent_model"], "cheap-model");
    assert!(
        subagent_set["title_model"].is_null(),
        "title model untouched"
    );
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw.get("agents")
            .and_then(toml::Value::as_table)
            .and_then(|agents| agents.get("explore"))
            .and_then(toml::Value::as_table)
            .and_then(|explore| explore.get("model"))
            .and_then(toml::Value::as_str),
        Some("cheap-model"),
        "writes [agents.explore] model in the global config"
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high"),
        "subagent model write preserves other keys"
    );
    assert!(
        raw.get("mcp").is_some(),
        "subagent model write preserves MCP servers"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "subagent model write never touches project config"
    );
    let ghost = invoke_ipc(
        &webview,
        "set_subagent_model",
        json!({"model": "ghost-model"}),
    )
    .expect_err("unknown subagent model over IPC");
    assert!(
        ghost
            .as_str()
            .unwrap_or_default()
            .contains("unknown subagent model `ghost-model`"),
        "{ghost}"
    );
    let still_set =
        invoke_ipc(&webview, "get_settings_overview", json!({})).expect("overview after bad set");
    assert_eq!(
        still_set["subagent_model"], "cheap-model",
        "failed subagent-model set leaves the overview unchanged"
    );
    let blank = invoke_ipc(&webview, "set_subagent_model", json!({"model": "   "}))
        .expect("blank subagent model is Automatic");
    assert!(blank["subagent_model"].is_null());
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert!(
        raw.get("agents").is_none(),
        "Automatic removes [agents.explore] model and prunes empty tables"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "clearing the global subagent model never touches project config"
    );

    // T47: General subagent model over IPC: a catalog model persists into
    // `[agents.general] model` globally, unknown ids reject without changing
    // anything, null restores Automatic, the Explore/other keys and the project
    // config are untouched.
    let general_set = invoke_ipc(
        &webview,
        "set_general_model",
        json!({"model": "cheap-model"}),
    )
    .expect("set_general_model IPC ok");
    assert_eq!(general_set["general_model"], "cheap-model");
    assert!(
        general_set["subagent_model"].is_null(),
        "the Explore model stays Automatic and independent"
    );
    assert!(
        general_set["title_model"].is_null(),
        "the title model stays Automatic and independent"
    );
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw.get("agents")
            .and_then(toml::Value::as_table)
            .and_then(|agents| agents.get("general"))
            .and_then(toml::Value::as_table)
            .and_then(|general| general.get("model"))
            .and_then(toml::Value::as_str),
        Some("cheap-model"),
        "writes [agents.general] model in the global config"
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high"),
        "general model write preserves other keys"
    );
    assert!(
        raw.get("mcp").is_some(),
        "general model write preserves MCP servers"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "general model write never touches project config"
    );
    let ghost = invoke_ipc(
        &webview,
        "set_general_model",
        json!({"model": "ghost-model"}),
    )
    .expect_err("unknown general model over IPC");
    assert!(
        ghost
            .as_str()
            .unwrap_or_default()
            .contains("unknown general subagent model `ghost-model`"),
        "{ghost}"
    );
    let still_set =
        invoke_ipc(&webview, "get_settings_overview", json!({})).expect("overview after bad set");
    assert_eq!(
        still_set["general_model"], "cheap-model",
        "failed general-model set leaves the overview unchanged"
    );
    let blank = invoke_ipc(&webview, "set_general_model", json!({"model": "   "}))
        .expect("blank general model is Automatic");
    assert!(blank["general_model"].is_null());
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert!(
        raw.get("agents").is_none(),
        "Automatic removes [agents.general] model and prunes empty tables"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "clearing the global general model never touches project config"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T19: title-generation model
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn title_model_uses_the_chosen_provider_and_automatic_keeps_the_explore_model() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("Answer one")),
        ScriptedTurn::new(text_turn("Answer two")),
        ScriptedTurn::delayed(text_turn("Answer three"), Duration::from_millis(600)),
        ScriptedTurn::new(text_turn("Answer four")),
    ])
    .await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&main_provider.base_url);
    write_title_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &main_provider.base_url,
        &title_provider.base_url,
    );
    fixture
        .paths
        .auth_store()
        .save_api_key("titleprov", "title-test-key")
        .expect("seed title provider auth");
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config parent"),
    )
    .expect("create config dir");
    std::fs::write(&fixture.paths.global_config, "future_key = \"keep-me\"\n")
        .expect("seed global config");
    let (runtime, sink) = start_runtime(&fixture).await;

    // --- Automatic: existing behavior (explore model) is unchanged ------------
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview")
            .title_model,
        None
    );
    let first = runtime
        .send_prompt("Please fix the login bug")
        .await
        .expect("first prompt");
    let finished = wait_for_turn_finished(&sink, first.session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let updated = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == first.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("automatic session title");
    assert!(
        matches!(updated, AgentEvent::SessionUpdated { title: Some(ref title), .. } if title == "Mock session title")
    );
    let after_first = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_first.model_id, TEST_MODEL);
    assert_eq!(
        persisted_title(&runtime, first.session_id).await.as_deref(),
        Some("Mock session title")
    );
    assert_eq!(
        title_provider.request_count(),
        0,
        "Automatic never calls the unchosen title provider"
    );
    let first_requests = main_provider.requests();
    assert_eq!(
        first_requests.len(),
        2,
        "one chat request plus one Automatic title request on the main provider"
    );
    assert_eq!(request_model(&first_requests[0]), TEST_MODEL);
    assert_eq!(
        request_model(&first_requests[1]),
        CHEAP_MODEL,
        "Automatic keeps using the explore/subagent model for titling"
    );
    assert!(first_requests[1].contains("You create short titles"));
    assert!(!first_requests[0].contains("You create short titles"));

    // --- Unknown title model: clean error, nothing written -------------------
    let config_before = std::fs::read_to_string(&fixture.paths.global_config).expect("config");
    let unknown = runtime
        .set_title_model(Some("ghost-model"))
        .await
        .expect_err("unknown title model");
    assert!(
        unknown.contains("unknown title-generation model `ghost-model`"),
        "{unknown}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config"),
        config_before,
        "a rejected title model never writes the config"
    );
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview")
            .title_model,
        None
    );

    // --- Explicit title model: persisted globally + active session preserved --
    let before_switch = runtime.bootstrap().await.expect("bootstrap before switch");
    let switched = runtime
        .set_title_model(Some(" title-model "))
        .await
        .expect("set title model");
    assert_eq!(switched.title_model.as_deref(), Some("title-model"));
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw.get("title_model").and_then(toml::Value::as_str),
        Some("title-model")
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me"),
        "title model write preserves unrelated keys"
    );
    let after_switch = runtime.bootstrap().await.expect("bootstrap after switch");
    let active_id = before_switch
        .session
        .as_ref()
        .expect("active session before switch")
        .id;
    assert_eq!(
        after_switch.session.as_ref().map(|session| session.id),
        before_switch.session.as_ref().map(|session| session.id),
        "active session preserved across the title-model rebuild"
    );
    assert_eq!(
        persisted_title(&runtime, active_id).await.as_deref(),
        Some("Mock session title")
    );
    assert_eq!(
        after_switch.messages.len(),
        before_switch.messages.len(),
        "transcript preserved across the title-model rebuild"
    );
    assert_eq!(
        after_switch.model_id, TEST_MODEL,
        "the main chat model is unchanged"
    );
    assert_eq!(after_switch.mode, before_switch.mode);
    assert_eq!(
        after_switch.reasoning_effort,
        before_switch.reasoning_effort
    );

    // --- New turn: the detached title request targets the chosen provider -----
    runtime.new_session().await.expect("second session");
    let second = runtime
        .send_prompt("Please add a regression test")
        .await
        .expect("second prompt");
    wait_for_turn_finished(&sink, second.session_id, EVENT_TIMEOUT).await;
    let updated = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == second.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("chosen-model session title");
    assert!(
        matches!(updated, AgentEvent::SessionUpdated { title: Some(ref title), .. } if title == "Mock session title")
    );
    let after_second = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_second.model_id, TEST_MODEL);
    assert_eq!(
        persisted_title(&runtime, second.session_id)
            .await
            .as_deref(),
        Some("Mock session title")
    );
    assert_eq!(
        title_provider.request_count(),
        1,
        "the chosen title provider received exactly the title request"
    );
    let title_requests = title_provider.requests();
    assert_eq!(
        request_model(&title_requests[0]),
        "title-model",
        "title request targets the chosen model id"
    );
    assert!(title_requests[0].contains("You create short titles"));
    assert!(title_requests[0].contains("Please add a regression test"));
    assert!(
        !title_requests[0].contains("Answer two"),
        "title request carries the first prompt, not the chat answer"
    );
    let title_heads = title_provider.request_heads();
    assert!(
        title_heads[0]
            .to_ascii_lowercase()
            .contains("x-api-key: title-test-key"),
        "the chosen provider's own auth is used: {}",
        title_heads[0]
    );
    let main_requests = main_provider.requests();
    assert_eq!(
        main_requests.len(),
        3,
        "the main provider only saw the second chat turn; titling went to the title provider"
    );
    assert_eq!(request_model(&main_requests[2]), TEST_MODEL);
    assert!(!main_requests[2].contains("You create short titles"));

    // --- Busy: a running turn refuses the title-model change cleanly ----------
    runtime
        .send_prompt("slow turn")
        .await
        .expect("start slow turn");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let busy_error = runtime
        .set_title_model(None)
        .await
        .expect_err("busy title-model change");
    assert!(
        busy_error.contains("while a turn is running"),
        "{busy_error}"
    );
    let raw_during: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw_during.get("title_model").and_then(toml::Value::as_str),
        Some("title-model"),
        "a refused busy change leaves the config untouched"
    );
    runtime.cancel_turn().await.expect("cancel slow turn");
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // --- Automatic again (blank = null): title requests return to explore ------
    let back = runtime
        .set_title_model(Some("   "))
        .await
        .expect("clear title model");
    assert_eq!(back.title_model, None);
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert!(
        raw.get("title_model").is_none(),
        "Automatic removes only the title_model key"
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    runtime.new_session().await.expect("fourth session");
    let fourth = runtime
        .send_prompt("Final automatic prompt")
        .await
        .expect("fourth prompt");
    wait_for_turn_finished(&sink, fourth.session_id, EVENT_TIMEOUT).await;
    let updated = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == fourth.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("automatic session title after clearing");
    assert!(
        matches!(updated, AgentEvent::SessionUpdated { title: Some(ref title), .. } if title == "Mock session title")
    );
    let after_fourth = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_fourth.model_id, TEST_MODEL);
    assert_eq!(
        persisted_title(&runtime, fourth.session_id)
            .await
            .as_deref(),
        Some("Mock session title")
    );
    assert_eq!(
        title_provider.request_count(),
        1,
        "no more title-provider calls after Automatic"
    );
    let main_requests = main_provider.requests();
    let last_two = &main_requests[main_requests.len() - 2..];
    assert_eq!(request_model(&last_two[0]), TEST_MODEL);
    assert_eq!(
        request_model(&last_two[1]),
        CHEAP_MODEL,
        "Automatic titling is back on the explore model"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_configured_title_model_falls_back_to_automatic_titling() {
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("Answer with fallback"))]).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_title_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &provider.base_url,
        &title_provider.base_url,
    );
    // No auth is seeded for `titleprov`: the model resolves in the catalog, but
    // its provider key is unavailable, so the runtime must fall back to
    // Automatic instead of failing startup or titling.
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config parent"),
    )
    .expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        "title_model = \"title-model\"\n",
    )
    .expect("seed title model");
    let (runtime, sink) = start_runtime(&fixture).await;
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview")
            .title_model
            .as_deref(),
        Some("title-model"),
        "the raw global preference is still reported"
    );
    let accepted = runtime
        .send_prompt("Explain the fallback path")
        .await
        .expect("prompt");
    wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    let updated = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == accepted.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("fallback session title");
    assert!(
        matches!(updated, AgentEvent::SessionUpdated { title: Some(ref title), .. } if title == "Mock session title")
    );
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(snapshot.model_id, TEST_MODEL);
    assert_eq!(
        persisted_title(&runtime, accepted.session_id)
            .await
            .as_deref(),
        Some("Mock session title")
    );
    assert_eq!(
        title_provider.request_count(),
        0,
        "a provider without a key is never called"
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(request_model(&requests[0]), TEST_MODEL);
    assert_eq!(
        request_model(&requests[1]),
        CHEAP_MODEL,
        "unavailable title model falls back to the existing Automatic explore model"
    );
    runtime.shutdown().await;
    provider.shutdown().await;
    title_provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T41: subagent (Explore) model setting
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_model_project_override_wins_over_the_global_setting_at_runtime() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(subagent_tool_turn("find the project override")),
        ScriptedTurn::new(text_turn("Explore summary via the project override")),
        ScriptedTurn::new(text_turn("Project override parent answer")),
        ScriptedTurn::new(subagent_tool_turn("still the project override")),
        ScriptedTurn::new(text_turn("Explore summary via the project override two")),
        ScriptedTurn::new(text_turn("Still project override parent answer")),
    ])
    .await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&main_provider.base_url);
    write_subagent_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &main_provider.base_url,
        &agent_provider.base_url,
        &title_provider.base_url,
    );
    fixture.seed_auth();
    fixture
        .paths
        .auth_store()
        .save_api_key("agentprov", "agent-test-key")
        .expect("seed agent provider auth");
    fixture
        .paths
        .auth_store()
        .save_api_key("titleprov", "title-test-key")
        .expect("seed title provider auth");
    // Global `[agents.explore] model = "agent-model"`; the default fixture
    // project config keeps `[agents.explore] model = "cheap-model"` and wins.
    seed_subagent_global_config(&fixture, Some("agent-model"));
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config");
    assert!(
        project_before.contains("[agents.explore]"),
        "the fixture project config carries an explore override"
    );

    let (runtime, sink) = start_runtime(&fixture).await;
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview")
            .subagent_model
            .as_deref(),
        Some("agent-model"),
        "the overview reports the global preference"
    );

    // --- runtime: the project `[agents.explore] model` wins over the global ---
    let first = runtime
        .send_prompt("Start with the project override")
        .await
        .expect("first prompt");
    wait_for_turn_finished(&sink, first.session_id, EVENT_TIMEOUT).await;
    let updated = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == first.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("first automatic session title");
    assert!(
        matches!(updated, AgentEvent::SessionUpdated { title: Some(ref title), .. } if title == "Mock session title")
    );
    let after_first = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_first.model_id, TEST_MODEL);
    assert_eq!(
        persisted_title(&runtime, first.session_id).await.as_deref(),
        Some("Mock session title")
    );
    assert_eq!(
        agent_provider.request_count(),
        0,
        "the global agent provider is not called while the project overrides it"
    );
    assert_eq!(title_provider.request_count(), 0);
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(
        main_non_title.len(),
        3,
        "parent step 1, child explore step, parent step 2"
    );
    assert_eq!(request_model(&main_non_title[0]), TEST_MODEL);
    assert_eq!(
        request_model(&main_non_title[1]),
        CHEAP_MODEL,
        "the Explore child follows the project explore override"
    );
    assert_eq!(request_model(&main_non_title[2]), TEST_MODEL);
    assert!(
        is_explore_child_request(&main_non_title[1]),
        "the child request carries the explore prompt"
    );
    assert!(!is_explore_child_request(&main_non_title[0]));
    let main_title = title_requests(&main_provider);
    assert_eq!(main_title.len(), 1);
    assert_eq!(
        request_model(&main_title[0]),
        CHEAP_MODEL,
        "Automatic titling follows the effective explore model (the project override)"
    );

    // --- a different global value still loses to the project override --------
    let switched = runtime
        .set_subagent_model(Some(" title-model "))
        .await
        .expect("set global subagent model");
    assert_eq!(switched.subagent_model.as_deref(), Some("title-model"));
    assert_eq!(switched.title_model, None);
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read global config"),
    )
    .expect("parse global config");
    assert_eq!(
        raw.get("agents")
            .and_then(toml::Value::as_table)
            .and_then(|agents| agents.get("explore"))
            .and_then(toml::Value::as_table)
            .and_then(|explore| explore.get("model"))
            .and_then(toml::Value::as_str),
        Some("title-model")
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me"),
        "the subagent model write preserves unrelated keys"
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert_eq!(
        raw.get("permissions")
            .and_then(toml::Value::as_table)
            .and_then(|permissions| permissions.get("subagent"))
            .and_then(toml::Value::as_str),
        Some("allow"),
        "the subagent model write preserves permissions"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "saving the global value never touches the project config"
    );

    runtime.new_session().await.expect("second session");
    let second = runtime
        .send_prompt("Still the project override")
        .await
        .expect("second prompt");
    wait_for_turn_finished(&sink, second.session_id, EVENT_TIMEOUT).await;
    wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == second.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("second automatic session title");
    let after_second = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_second.model_id, TEST_MODEL);
    assert_eq!(
        agent_provider.request_count(),
        0,
        "the saved global agent model still never runs while the project overrides it"
    );
    assert_eq!(title_provider.request_count(), 0);
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 6);
    assert_eq!(request_model(&main_non_title[3]), TEST_MODEL);
    assert_eq!(
        request_model(&main_non_title[4]),
        CHEAP_MODEL,
        "the project override keeps routing the Explore child"
    );
    assert_eq!(request_model(&main_non_title[5]), TEST_MODEL);
    assert!(is_explore_child_request(&main_non_title[4]));
    let main_title = title_requests(&main_provider);
    assert_eq!(main_title.len(), 2);
    assert!(
        main_title
            .iter()
            .all(|body| request_model(body) == CHEAP_MODEL),
        "Automatic titling keeps following the project explore model"
    );
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview after switch")
            .subagent_model
            .as_deref(),
        Some("title-model"),
        "the overview still reports the global preference"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_model_rebuild_routes_explore_and_explicit_title_override_stays_independent() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(subagent_tool_turn("use the agent provider")),
        ScriptedTurn::new(text_turn("Agent provider parent answer")),
        ScriptedTurn::new(subagent_tool_turn("use automatic")),
        ScriptedTurn::new(text_turn("Automatic fallback explore summary")),
        ScriptedTurn::new(text_turn("Automatic fallback parent answer")),
        ScriptedTurn::new(text_turn("Title override parent answer")),
        ScriptedTurn::new(subagent_tool_turn("use both overrides")),
        ScriptedTurn::new(text_turn("Both overrides parent answer")),
    ])
    .await;
    let agent_provider = MockProvider::start(vec![ScriptedTurn::new(text_turn(
        "Explore summary from the agent provider",
    ))])
    .await;
    let title_provider = MockProvider::start(vec![ScriptedTurn::new(text_turn(
        "Explore summary from the title provider",
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&main_provider.base_url);
    write_project_config_without_explore(&fixture.workspace);
    write_subagent_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &main_provider.base_url,
        &agent_provider.base_url,
        &title_provider.base_url,
    );
    fixture.seed_auth();
    fixture
        .paths
        .auth_store()
        .save_api_key("agentprov", "agent-test-key")
        .expect("seed agent provider auth");
    fixture
        .paths
        .auth_store()
        .save_api_key("titleprov", "title-test-key")
        .expect("seed title provider auth");
    seed_subagent_global_config(&fixture, Some("agent-model"));
    let (runtime, sink) = start_runtime(&fixture).await;
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview")
            .subagent_model
            .as_deref(),
        Some("agent-model")
    );

    // --- configured explore model: its own provider/model/auth + Automatic title ---
    let first = runtime
        .send_prompt("Use the agent provider")
        .await
        .expect("first prompt");
    wait_for_turn_finished(&sink, first.session_id, EVENT_TIMEOUT).await;
    wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == first.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("first session title");
    let after_first = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_first.model_id, TEST_MODEL);
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(
        main_non_title.len(),
        2,
        "only parent requests hit the main provider"
    );
    assert!(main_non_title
        .iter()
        .all(|body| request_model(body) == TEST_MODEL));
    assert!(!main_non_title
        .iter()
        .any(|body| is_explore_child_request(body)));
    let agent_non_title = non_title_requests(&agent_provider);
    assert_eq!(
        agent_non_title.len(),
        1,
        "the Explore child ran on the configured provider"
    );
    assert_eq!(request_model(&agent_non_title[0]), "agent-model");
    assert!(is_explore_child_request(&agent_non_title[0]));
    assert!(agent_non_title[0].contains("use the agent provider"));
    let agent_heads = agent_provider.request_heads();
    assert!(!agent_heads.is_empty());
    assert!(
        agent_heads.iter().all(|head| head
            .to_ascii_lowercase()
            .contains("x-api-key: agent-test-key")),
        "the configured provider's own auth is used: {agent_heads:?}"
    );
    let agent_title = title_requests(&agent_provider);
    assert_eq!(
        agent_title.len(),
        1,
        "Automatic titling follows the configured explore model"
    );
    assert_eq!(request_model(&agent_title[0]), "agent-model");
    assert!(agent_title[0].contains("You create short titles"));
    assert_eq!(title_requests(&main_provider).len(), 0);
    assert_eq!(title_provider.request_count(), 0);

    // --- Automatic: clearing the setting restores the chat-model fallback -----
    let before_auto = runtime
        .bootstrap()
        .await
        .expect("bootstrap before automatic");
    let cleared = runtime
        .set_subagent_model(None)
        .await
        .expect("clear subagent model");
    assert_eq!(cleared.subagent_model, None);
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read global config"),
    )
    .expect("parse global config");
    assert!(
        raw.get("agents").is_none(),
        "Automatic removes [agents.explore] model and prunes the empty tables"
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert!(raw.get("permissions").is_some());
    let after_auto = runtime
        .bootstrap()
        .await
        .expect("bootstrap after automatic");
    assert_eq!(
        after_auto.session.as_ref().map(|session| session.id),
        before_auto.session.as_ref().map(|session| session.id),
        "the active session is preserved across the subagent-model rebuild"
    );
    assert_eq!(
        after_auto.messages.len(),
        before_auto.messages.len(),
        "the transcript is preserved across the subagent-model rebuild"
    );
    assert_eq!(
        after_auto.model_id, TEST_MODEL,
        "the main chat model is unchanged"
    );
    assert_eq!(after_auto.mode, before_auto.mode);
    assert_eq!(after_auto.reasoning_effort, before_auto.reasoning_effort);

    runtime.new_session().await.expect("second session");
    let second = runtime
        .send_prompt("Use automatic")
        .await
        .expect("second prompt");
    wait_for_turn_finished(&sink, second.session_id, EVENT_TIMEOUT).await;
    wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == second.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("second session title");
    let after_second = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_second.model_id, TEST_MODEL);
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 5);
    assert!(
        main_non_title[2..]
            .iter()
            .all(|body| request_model(body) == TEST_MODEL),
        "Automatic runs the Explore child on the selected chat model"
    );
    assert!(
        is_explore_child_request(&main_non_title[3]),
        "the Explore child request lands on the main provider"
    );
    assert!(!is_explore_child_request(&main_non_title[2]));
    let main_title = title_requests(&main_provider);
    assert_eq!(
        main_title.len(),
        1,
        "Automatic titling follows the chat model again"
    );
    assert_eq!(request_model(&main_title[0]), TEST_MODEL);
    assert_eq!(
        non_title_requests(&agent_provider).len(),
        1,
        "no new Explore calls hit the previously configured provider"
    );
    assert_eq!(title_requests(&agent_provider).len(), 1);
    assert_eq!(title_provider.request_count(), 0);

    // --- explicit title override is unaffected by Automatic subagents ---------
    let with_title = runtime
        .set_title_model(Some("agent-model"))
        .await
        .expect("set explicit title model");
    assert_eq!(with_title.title_model.as_deref(), Some("agent-model"));
    assert_eq!(with_title.subagent_model, None);
    runtime.new_session().await.expect("third session");
    let third = runtime
        .send_prompt("Title override only")
        .await
        .expect("third prompt");
    wait_for_turn_finished(&sink, third.session_id, EVENT_TIMEOUT).await;
    wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == third.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("third session title");
    let after_third = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_third.model_id, TEST_MODEL);
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 6, "a plain parent turn only");
    assert_eq!(request_model(&main_non_title[5]), TEST_MODEL);
    let agent_title = title_requests(&agent_provider);
    assert_eq!(
        agent_title.len(),
        2,
        "the explicit title model overrides Automatic titling"
    );
    assert_eq!(request_model(&agent_title[1]), "agent-model");
    assert_eq!(
        title_requests(&main_provider).len(),
        1,
        "the main provider no longer receives title requests"
    );
    assert_eq!(title_provider.request_count(), 0);

    // --- both overrides: subagent → titleprov/title-model, title → agentprov/agent-model ---
    let both = runtime
        .set_subagent_model(Some("title-model"))
        .await
        .expect("set subagent model after explicit title override");
    assert_eq!(both.subagent_model.as_deref(), Some("title-model"));
    assert_eq!(
        both.title_model.as_deref(),
        Some("agent-model"),
        "an explicit title override is unaffected by a subagent change"
    );
    runtime.new_session().await.expect("fourth session");
    let fourth = runtime
        .send_prompt("Use both overrides")
        .await
        .expect("fourth prompt");
    wait_for_turn_finished(&sink, fourth.session_id, EVENT_TIMEOUT).await;
    wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == fourth.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("fourth session title");
    let after_fourth = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after_fourth.model_id, TEST_MODEL);
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 8);
    assert!(main_non_title[6..]
        .iter()
        .all(|body| request_model(body) == TEST_MODEL));
    assert!(
        !main_non_title[6..]
            .iter()
            .any(|body| is_explore_child_request(body)),
        "the Explore child does not run on the main provider"
    );
    let title_non_title = non_title_requests(&title_provider);
    assert_eq!(
        title_non_title.len(),
        1,
        "the Explore child uses the configured subagent model"
    );
    assert_eq!(request_model(&title_non_title[0]), "title-model");
    assert!(is_explore_child_request(&title_non_title[0]));
    assert!(title_non_title[0].contains("use both overrides"));
    let title_heads = title_provider.request_heads();
    assert!(
        title_heads.iter().all(|head| head
            .to_ascii_lowercase()
            .contains("x-api-key: title-test-key")),
        "the subagent provider uses its own auth: {title_heads:?}"
    );
    assert_eq!(
        title_requests(&title_provider).len(),
        0,
        "Automatic titling is overridden by the explicit title model"
    );
    let agent_title = title_requests(&agent_provider);
    assert_eq!(
        agent_title.len(),
        3,
        "the explicit title override still routes titles to the agent provider"
    );
    assert_eq!(request_model(&agent_title[2]), "agent-model");
    assert_eq!(
        non_title_requests(&agent_provider).len(),
        1,
        "no new Explore child calls hit the agent provider"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_subagent_model_falls_back_to_the_automatic_chat_model() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(subagent_tool_turn("fallback exploration")),
        ScriptedTurn::new(text_turn("Fallback explore summary")),
        ScriptedTurn::new(text_turn("Fallback parent answer")),
    ])
    .await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&main_provider.base_url);
    write_project_config_without_explore(&fixture.workspace);
    write_subagent_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &main_provider.base_url,
        &agent_provider.base_url,
        &title_provider.base_url,
    );
    // Only the main provider is connected: neither agentprov nor titleprov has
    // an API key. A stale unknown explore model must not block startup either.
    fixture.seed_auth();
    seed_subagent_global_config(&fixture, Some("ghost-model"));
    let (runtime, sink) = start_runtime(&fixture).await;
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview")
            .subagent_model
            .as_deref(),
        Some("ghost-model"),
        "the raw global preference is still reported"
    );

    // A catalog model whose provider has no key can still be saved; the
    // runtime logs a warning and falls back to Automatic until the key exists.
    let accepted = runtime
        .set_subagent_model(Some("agent-model"))
        .await
        .expect("persist a catalog model whose provider is not connected");
    assert_eq!(accepted.subagent_model.as_deref(), Some("agent-model"));

    let first = runtime
        .send_prompt("Fallback test")
        .await
        .expect("prompt with fallback subagent model");
    wait_for_turn_finished(&sink, first.session_id, EVENT_TIMEOUT).await;
    let updated = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SessionUpdated { session_id, title: Some(_), .. }
                    if *session_id == first.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("fallback automatic session title");
    assert!(
        matches!(updated, AgentEvent::SessionUpdated { title: Some(ref title), .. } if title == "Mock session title")
    );
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after.model_id, TEST_MODEL);
    assert_eq!(
        persisted_title(&runtime, first.session_id).await.as_deref(),
        Some("Mock session title")
    );
    assert_eq!(
        agent_provider.request_count(),
        0,
        "a provider without a key is never called"
    );
    assert_eq!(title_provider.request_count(), 0);
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 3);
    assert!(
        main_non_title
            .iter()
            .all(|body| request_model(body) == TEST_MODEL),
        "an unavailable subagent model falls back to the selected chat model"
    );
    assert!(
        is_explore_child_request(&main_non_title[1]),
        "the Explore child ran on the fallback chat model"
    );
    let main_title = title_requests(&main_provider);
    assert_eq!(main_title.len(), 1);
    assert_eq!(
        request_model(&main_title[0]),
        TEST_MODEL,
        "Automatic titling follows the fallback explore model"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_model_command_refuses_busy_unknown_and_rolls_back_a_failed_rebuild() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("slow reply"), Duration::from_millis(600)),
        ScriptedTurn::new(text_turn("After cancel")),
    ])
    .await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&main_provider.base_url);
    write_subagent_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &main_provider.base_url,
        &agent_provider.base_url,
        &title_provider.base_url,
    );
    fixture.seed_auth();
    fixture
        .paths
        .auth_store()
        .save_api_key("agentprov", "agent-test-key")
        .expect("seed agent provider auth");
    fixture
        .paths
        .auth_store()
        .save_api_key("titleprov", "title-test-key")
        .expect("seed title provider auth");
    seed_subagent_global_config(&fixture, Some("agent-model"));
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config");
    let config_before =
        std::fs::read_to_string(&fixture.paths.global_config).expect("read global config");
    let (runtime, _sink) = start_runtime(&fixture).await;
    let overview = runtime.settings_overview().await.expect("overview");
    assert_eq!(overview.subagent_model.as_deref(), Some("agent-model"));
    assert_eq!(overview.title_model, None);

    // --- unknown model: clean error, nothing written --------------------------
    let unknown = runtime
        .set_subagent_model(Some("ghost-model"))
        .await
        .expect_err("unknown subagent model");
    assert!(
        unknown.contains("unknown subagent model `ghost-model`"),
        "{unknown}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        config_before,
        "a rejected subagent model never writes the config"
    );

    // --- length / control-character validation, nothing written ----------------
    let long = "a".repeat(201);
    let too_long = runtime
        .set_subagent_model(Some(&long))
        .await
        .expect_err("too-long subagent model");
    assert!(too_long.contains("characters or fewer"), "{too_long}");
    let control = runtime
        .set_subagent_model(Some("bad\nmodel"))
        .await
        .expect_err("control-character subagent model");
    assert!(control.contains("control characters"), "{control}");
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        config_before,
        "invalid subagent model input never writes the config"
    );

    // --- busy turn: refused cleanly, config and preference untouched ----------
    runtime
        .send_prompt("slow turn")
        .await
        .expect("start slow turn");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let busy_error = runtime
        .set_subagent_model(None)
        .await
        .expect_err("busy subagent model change");
    assert!(
        busy_error.contains("Cannot change the subagent model while a turn is running"),
        "{busy_error}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        config_before,
        "a refused busy change leaves the config untouched"
    );
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview while busy")
            .subagent_model
            .as_deref(),
        Some("agent-model"),
        "a refused busy change leaves the saved preference untouched"
    );
    runtime.cancel_turn().await.expect("cancel slow turn");
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // --- failed rebuild: previous config text restored, old runtime kept ------
    let before_rollback = runtime
        .bootstrap()
        .await
        .expect("bootstrap before rollback");
    let mut broken: toml::Table = toml::from_str(&config_before).expect("parse original config");
    broken.insert(
        "reasoning_effort".to_owned(),
        toml::Value::String("bogus".to_owned()),
    );
    let broken_text =
        crate::setup::serialize_global_config(&broken).expect("serialize broken config");
    std::fs::write(&fixture.paths.global_config, &broken_text).expect("write broken config");
    let failed = runtime
        .set_subagent_model(Some("cheap-model"))
        .await
        .expect_err("failed rebuild");
    assert!(
        failed.contains("failed to apply the subagent model"),
        "{failed}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config after rollback"),
        broken_text,
        "failed rebuild restores the previous config text"
    );
    let after_rollback = runtime.bootstrap().await.expect("old runtime still works");
    assert_eq!(
        after_rollback.session.as_ref().map(|session| session.id),
        before_rollback.session.as_ref().map(|session| session.id),
        "the active session is preserved after rollback"
    );
    assert_eq!(
        after_rollback.messages.len(),
        before_rollback.messages.len(),
        "the transcript is preserved after rollback"
    );
    assert_eq!(after_rollback.model_id, before_rollback.model_id);
    assert_eq!(after_rollback.mode, before_rollback.mode);
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview after rollback")
            .subagent_model
            .as_deref(),
        Some("agent-model"),
        "the rolled-back preference is still reported"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "rollback never touches the project config"
    );

    // --- repair the config, then set / no-op / clear through the command -------
    std::fs::write(&fixture.paths.global_config, &config_before).expect("restore valid config");
    let switched = runtime
        .set_subagent_model(Some(" cheap-model "))
        .await
        .expect("set subagent model after repair");
    assert_eq!(switched.subagent_model.as_deref(), Some("cheap-model"));
    assert_eq!(switched.title_model, None);
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw.get("agents")
            .and_then(toml::Value::as_table)
            .and_then(|agents| agents.get("explore"))
            .and_then(toml::Value::as_table)
            .and_then(|explore| explore.get("model"))
            .and_then(toml::Value::as_str),
        Some("cheap-model"),
        "the trimmed id is written under [agents.explore] model"
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert!(raw.get("permissions").is_some());
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "setting the subagent model never touches the project config"
    );

    let switched_text =
        std::fs::read_to_string(&fixture.paths.global_config).expect("read switched config");
    let again = runtime
        .set_subagent_model(Some("cheap-model"))
        .await
        .expect("no-op subagent set");
    assert_eq!(again.subagent_model.as_deref(), Some("cheap-model"));
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        switched_text,
        "selecting the already-saved model is a no-op"
    );

    let cleared = runtime
        .set_subagent_model(Some("   "))
        .await
        .expect("clear subagent model");
    assert_eq!(cleared.subagent_model, None);
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert!(
        raw.get("agents").is_none(),
        "Automatic removes [agents.explore] model and prunes the empty table"
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me"),
        "clearing the subagent model preserves unrelated keys"
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert!(
        raw.get("permissions").is_some(),
        "clearing the subagent model preserves permissions"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "clearing the subagent model never touches the project config"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T47: General subagent + role model
// ---------------------------------------------------------------------------

/// Write a four-provider fixture for General subagent tests: project config
/// without `[agents.explore]`/`[agents.general]`, auth for every provider and
/// optional global role overrides.
fn general_provider_fixture(
    main_provider: &MockProvider,
    general_provider: &MockProvider,
    agent_provider: &MockProvider,
    title_provider: &MockProvider,
    explore: Option<&str>,
    general: Option<&str>,
) -> WorkspaceFixture {
    let fixture = WorkspaceFixture::new(&main_provider.base_url);
    write_project_config_without_explore(&fixture.workspace);
    write_general_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &main_provider.base_url,
        &general_provider.base_url,
        &agent_provider.base_url,
        &title_provider.base_url,
    );
    fixture.seed_auth();
    fixture
        .paths
        .auth_store()
        .save_api_key("agentprov", "agent-test-key")
        .expect("seed agent provider auth");
    fixture
        .paths
        .auth_store()
        .save_api_key("generalprov", "general-test-key")
        .expect("seed general provider auth");
    fixture
        .paths
        .auth_store()
        .save_api_key("titleprov", "title-test-key")
        .expect("seed title provider auth");
    seed_general_global_config(&fixture, explore, general);
    fixture
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn general_subagent_child_edits_a_real_file_on_its_own_provider_and_automatic_uses_the_chat_model(
) {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(general_tool_turn("write the general report")),
        ScriptedTurn::new(text_turn("General parent answer")),
        ScriptedTurn::new(subagent_tool_turn("read-only explore")),
        ScriptedTurn::new(text_turn("Explore parent answer")),
        ScriptedTurn::new(general_tool_turn("automatic general")),
        ScriptedTurn::new(write_tool_turn(
            "general-report.txt",
            "written automatically by the chat model\n",
        )),
        ScriptedTurn::new(text_turn("Automatic general child summary")),
        ScriptedTurn::new(text_turn("Automatic general parent answer")),
    ])
    .await;
    let general_provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn(
            "general-report.txt",
            "written by general on its own provider\n",
        )),
        ScriptedTurn::new(text_turn(
            "Wrote general-report.txt from the general provider",
        )),
    ])
    .await;
    let agent_provider = MockProvider::start(vec![ScriptedTurn::new(text_turn(
        "Explore summary from the agent provider",
    ))])
    .await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = general_provider_fixture(
        &main_provider,
        &general_provider,
        &agent_provider,
        &title_provider,
        Some("agent-model"),
        Some("general-model"),
    );
    fixture.write_workspace_file("general-report.txt", "before\n");
    let (runtime, sink) = start_runtime(&fixture).await;
    let overview = runtime.settings_overview().await.expect("overview");
    assert_eq!(overview.general_model.as_deref(), Some("general-model"));
    assert_eq!(overview.subagent_model.as_deref(), Some("agent-model"));

    // --- configured general model: dedicated provider/model/auth + real edit ---
    let first = runtime
        .send_prompt("write the general report")
        .await
        .expect("first prompt");
    // The general child's write tool asks the SAME permission requester as the
    // parent: the prompt reaches the host mirror with the child session id.
    let permission = wait_for_pending_permission(&runtime).await;
    assert_eq!(permission.action, PermissionAction::Edit);
    assert!(
        permission.target.ends_with("general-report.txt"),
        "unexpected permission target: {}",
        permission.target
    );
    assert_ne!(
        permission.session_id, first.session_id,
        "the edit prompt must belong to the general child session"
    );
    assert!(
        runtime
            .reply_permission(&permission.id.to_string(), PermissionDecision::AllowAlways)
            .await
            .expect("reply permission"),
        "the shared permission requester accepts the UI reply"
    );
    wait_for_turn_finished(&sink, first.session_id, EVENT_TIMEOUT).await;
    let after_first = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        after_first.model_id, TEST_MODEL,
        "the main chat model is unchanged by the general subagent"
    );

    // The general child session: parent link, Build mode, general model, task
    // label from the first prompt, listed in the existing session list.
    let sessions = runtime.list_sessions().await.expect("list sessions");
    let child = sessions
        .iter()
        .find(|session| session.parent_id == Some(first.session_id))
        .expect("general child session is listed under its parent");
    let child_id = child.id;
    assert_eq!(child.mode, AgentMode::Build);
    assert_eq!(child.model_id, "general-model");
    assert_eq!(child.title, "write the general report");
    assert_eq!(
        permission.session_id, child_id,
        "the child edit was routed through the parent's permission requester"
    );

    // The child ran on the configured general provider/model with its own key,
    // the write-capable prompt and every non-subagent tool.
    let general_non_title = non_title_requests(&general_provider);
    assert_eq!(
        general_non_title.len(),
        2,
        "the general child ran its write step and summary step on the configured provider"
    );
    assert!(general_non_title
        .iter()
        .all(|body| request_model(body) == "general-model"));
    assert!(general_non_title
        .iter()
        .all(|body| is_general_child_request(body)));
    assert!(general_non_title[0].contains("write the general report"));
    let child_tools = request_tool_names(&general_non_title[0]);
    for tool in [
        "read",
        "write",
        "edit",
        "apply_patch",
        "glob",
        "grep",
        "list",
        "bash",
        "webfetch",
        "todowrite",
    ] {
        assert!(
            child_tools.iter().any(|name| name == tool),
            "general child is missing built-in `{tool}`: {child_tools:?}"
        );
    }
    assert!(
        !child_tools.iter().any(|name| name == "subagent"),
        "a general child must not be able to recurse: {child_tools:?}"
    );
    let general_heads = general_provider.request_heads();
    assert!(!general_heads.is_empty());
    assert!(
        general_heads.iter().all(|head| head
            .to_ascii_lowercase()
            .contains("x-api-key: general-test-key")),
        "the general provider's own auth is used: {general_heads:?}"
    );

    // The parent ran on the main provider with the normal system prompt and
    // only saw the child's final summary as the subagent tool result.
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(
        main_non_title.len(),
        2,
        "only parent requests hit the main provider for the first turn"
    );
    assert!(main_non_title
        .iter()
        .all(|body| request_model(body) == TEST_MODEL));
    assert!(!main_non_title
        .iter()
        .any(|body| is_general_child_request(body) || is_explore_child_request(body)));
    let events = sink.events();
    let parent_completed = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                session_id,
                name,
                output,
                is_error,
                ..
            } if *session_id == first.session_id && name == "subagent" => {
                Some((output.clone(), *is_error))
            }
            _ => None,
        })
        .expect("parent subagent tool completion");
    assert!(
        !parent_completed.1,
        "unexpected error: {}",
        parent_completed.0
    );
    assert_eq!(
        parent_completed.0, "Wrote general-report.txt from the general provider",
        "the parent subagent result is only the child's final summary"
    );
    // Child events carry the child session id; SessionCreated records Build
    // mode, the general model and the task title.
    let created = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::SessionCreated {
                session_id,
                parent_id,
                mode,
                model_id,
                title,
                ..
            } if *session_id == child_id => {
                Some((*parent_id, *mode, model_id.clone(), title.clone()))
            }
            _ => None,
        })
        .expect("child SessionCreated event");
    assert_eq!(created.0, Some(first.session_id));
    assert_eq!(created.1, AgentMode::Build);
    assert_eq!(created.2, "general-model");
    assert_eq!(created.3, "write the general report");
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallStarted { session_id, name, .. }
                if *session_id == child_id && name == "write"
        )),
        "the child write tool event carries the child session id"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::StepFinished { session_id, model_id, .. }
                if *session_id == child_id && model_id == "general-model"
        )),
        "the child step event carries the general model id"
    );

    // The edit is real and undoable through the child session's snapshot.
    assert_eq!(
        fixture.read_workspace_file("general-report.txt"),
        "written by general on its own provider\n"
    );
    let undone = runtime
        .undo_snapshot(Some(&child_id.to_string()))
        .await
        .expect("undo the general child's edit");
    assert_eq!(
        undone.restored_files,
        vec!["general-report.txt".to_owned()],
        "the general child's edit is captured as an undoable snapshot"
    );
    assert_eq!(
        fixture.read_workspace_file("general-report.txt"),
        "before\n"
    );

    // --- Explore is unchanged: own provider/model, read-only tools only ------
    runtime
        .new_session()
        .await
        .expect("new session for explore");
    let second = runtime
        .send_prompt("read-only explore")
        .await
        .expect("second prompt");
    wait_for_turn_finished(&sink, second.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let agent_non_title = non_title_requests(&agent_provider);
    assert_eq!(
        agent_non_title.len(),
        1,
        "the Explore child runs on the configured explore provider"
    );
    assert_eq!(request_model(&agent_non_title[0]), "agent-model");
    assert!(is_explore_child_request(&agent_non_title[0]));
    let explore_tools = request_tool_names(&agent_non_title[0]);
    assert!(
        !explore_tools.iter().any(|name| name == "write"),
        "Explore stays read-only: {explore_tools:?}"
    );
    assert!(!explore_tools.iter().any(|name| name == "subagent"));
    assert_eq!(
        non_title_requests(&general_provider).len(),
        2,
        "an Explore run never touches the general provider"
    );
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(
        main_non_title.len(),
        4,
        "only parent requests hit the main provider for the second turn"
    );
    assert!(main_non_title[2..]
        .iter()
        .all(|body| request_model(body) == TEST_MODEL));

    // --- Automatic: clearing [agents.general] moves the general child back to
    // the chat model/provider; Explore and the main model stay put. -----------
    let before_auto = runtime
        .bootstrap()
        .await
        .expect("bootstrap before automatic");
    let cleared = runtime
        .set_general_model(None)
        .await
        .expect("clear general subagent model");
    assert_eq!(cleared.general_model, None);
    assert_eq!(
        cleared.subagent_model.as_deref(),
        Some("agent-model"),
        "Explore stays configured when only General is cleared"
    );
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read global config"),
    )
    .expect("parse global config");
    let agent_table = raw
        .get("agents")
        .and_then(toml::Value::as_table)
        .expect("agents table keeps explore");
    assert!(
        agent_table.get("general").is_none(),
        "Automatic prunes [agents.general]"
    );
    assert_eq!(
        agent_table
            .get("explore")
            .and_then(toml::Value::as_table)
            .and_then(|explore| explore.get("model"))
            .and_then(toml::Value::as_str),
        Some("agent-model")
    );
    let after_auto = runtime
        .bootstrap()
        .await
        .expect("bootstrap after automatic");
    assert_eq!(
        after_auto.session.as_ref().map(|session| session.id),
        before_auto.session.as_ref().map(|session| session.id),
        "the active session is preserved across the general-model rebuild"
    );
    assert_eq!(
        after_auto.messages.len(),
        before_auto.messages.len(),
        "the transcript is preserved across the general-model rebuild"
    );
    assert_eq!(after_auto.model_id, TEST_MODEL);
    assert_eq!(after_auto.mode, before_auto.mode);
    assert_eq!(after_auto.reasoning_effort, before_auto.reasoning_effort);

    runtime
        .new_session()
        .await
        .expect("new session for automatic general");
    let third = runtime
        .send_prompt("automatic general")
        .await
        .expect("third prompt");
    wait_for_turn_finished(&sink, third.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(
        main_non_title.len(),
        8,
        "the parent and the Automatic general child both ran on the main provider"
    );
    assert!(main_non_title[4..]
        .iter()
        .all(|body| request_model(body) == TEST_MODEL));
    assert!(
        is_general_child_request(&main_non_title[5])
            && is_general_child_request(&main_non_title[6]),
        "Automatic runs the general child on the selected chat model/provider"
    );
    assert!(
        !is_general_child_request(&main_non_title[4])
            && !is_general_child_request(&main_non_title[7])
    );
    assert_eq!(
        non_title_requests(&general_provider).len(),
        2,
        "no new general calls hit the previously configured provider"
    );
    assert_eq!(
        non_title_requests(&agent_provider).len(),
        1,
        "the Explore provider still serves only Explore"
    );
    assert_eq!(title_provider.request_count(), 0);
    assert_eq!(
        fixture.read_workspace_file("general-report.txt"),
        "written automatically by the chat model\n"
    );
    let automatic_child = runtime
        .list_sessions()
        .await
        .expect("list sessions")
        .into_iter()
        .find(|session| session.parent_id == Some(third.session_id))
        .expect("automatic general child session");
    assert_eq!(automatic_child.mode, AgentMode::Build);
    assert_eq!(automatic_child.model_id, TEST_MODEL);

    runtime.shutdown().await;
    main_provider.shutdown().await;
    general_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn general_subagent_is_refused_from_a_plan_parent_over_the_desktop_runtime() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(general_tool_turn("edit a file from plan")),
        ScriptedTurn::new(text_turn("Plan parent continued")),
    ])
    .await;
    let general_provider = MockProvider::start(Vec::new()).await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = general_provider_fixture(
        &main_provider,
        &general_provider,
        &agent_provider,
        &title_provider,
        Some("agent-model"),
        Some("general-model"),
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.expect("new session");
    runtime
        .switch_mode(AgentMode::Plan)
        .await
        .expect("switch to plan");
    let sent = runtime
        .send_prompt("try a general child from plan")
        .await
        .expect("plan prompt");
    assert_eq!(sent.session_id, session.session.id);
    wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(after.mode, AgentMode::Plan);

    // Refused before any child session or provider call: the read-only parent
    // can still use Explore, but never a write-capable General child.
    let children: Vec<_> = runtime
        .list_sessions()
        .await
        .expect("list sessions")
        .into_iter()
        .filter(|session| session.parent_id.is_some())
        .collect();
    assert!(
        children.is_empty(),
        "Plan must not create a general child session: {children:?}"
    );
    assert_eq!(general_provider.request_count(), 0);
    assert_eq!(non_title_requests(&agent_provider).len(), 0);
    let completed = sink
        .events()
        .into_iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                session_id,
                name,
                output,
                is_error,
                ..
            } if session_id == sent.session_id && name == "subagent" => Some((output, is_error)),
            _ => None,
        })
        .expect("parent subagent tool completion");
    assert!(completed.1, "a Plan general call must be an error result");
    assert!(
        completed.0.contains("write-capable") && completed.0.contains("plan mode"),
        "unexpected refusal: {}",
        completed.0
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    general_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_turn_propagates_to_the_general_child() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(general_tool_turn("long running general task")),
        ScriptedTurn::new(text_turn("After cancel")),
    ])
    .await;
    let general_provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("stalled general answer"),
        Duration::from_secs(30),
    )])
    .await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = general_provider_fixture(
        &main_provider,
        &general_provider,
        &agent_provider,
        &title_provider,
        None,
        Some("general-model"),
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let sent = runtime
        .send_prompt("start a long general task")
        .await
        .expect("prompt");
    wait_for_requests(&general_provider, 1, EVENT_TIMEOUT).await;

    // The general child session exists and is Build mode on the general model
    // while the child's provider stream is still open.
    let child = runtime
        .list_sessions()
        .await
        .expect("list sessions")
        .into_iter()
        .find(|session| session.parent_id == Some(sent.session_id))
        .expect("general child session while the turn is running");
    assert_eq!(child.mode, AgentMode::Build);
    assert_eq!(child.model_id, "general-model");

    runtime.cancel_turn().await.expect("cancel turn");
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // Stop propagates: both the parent turn and the general child finish as
    // Cancelled, and the parent subagent call gets a synthetic cancelled result.
    let events = sink.events();
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, reason: TurnStopReason::Cancelled, .. }
                if *session_id == child.id
        )),
        "the general child turn was cancelled"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, reason: TurnStopReason::Cancelled, .. }
                if *session_id == sent.session_id
        )),
        "the parent turn was cancelled"
    );
    let parent_completed = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                session_id,
                name,
                output,
                is_error,
                ..
            } if *session_id == sent.session_id && name == "subagent" => {
                Some((output.clone(), *is_error))
            }
            _ => None,
        })
        .expect("parent subagent tool completion");
    assert!(parent_completed.1);
    assert_eq!(parent_completed.0, "Cancelled by user");
    // No orphan retry: the cancelled child's provider was called exactly once.
    assert_eq!(general_provider.request_count(), 1);

    runtime.shutdown().await;
    main_provider.shutdown().await;
    general_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unavailable_general_model_falls_back_to_the_automatic_chat_model() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(general_tool_turn("fallback after unknown")),
        ScriptedTurn::new(text_turn("Fallback general summary one")),
        ScriptedTurn::new(text_turn("Parent after unknown fallback")),
        ScriptedTurn::new(general_tool_turn("fallback after missing key")),
        ScriptedTurn::new(text_turn("Fallback general summary two")),
        ScriptedTurn::new(text_turn("Parent after missing-key fallback")),
    ])
    .await;
    let general_provider = MockProvider::start(Vec::new()).await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = general_provider_fixture(
        &main_provider,
        &general_provider,
        &agent_provider,
        &title_provider,
        None,
        Some("ghost-model"),
    );
    // A keyless provider is a startup warning, never a startup failure: remove
    // the one the fixture seeded for `generalprov`.
    assert!(
        fixture
            .paths
            .auth_store()
            .remove_api_key("generalprov")
            .expect("remove seeded general provider auth"),
        "the fixture seeded a general provider key"
    );

    let (runtime, sink) = start_runtime(&fixture).await;
    // The unknown preference is still reported raw; the runtime warned and
    // fell back to the chat model instead of blocking startup.
    let overview = runtime.settings_overview().await.expect("overview");
    assert_eq!(overview.general_model.as_deref(), Some("ghost-model"));
    let first = runtime
        .send_prompt("fallback after unknown")
        .await
        .expect("first prompt");
    wait_for_turn_finished(&sink, first.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 3);
    assert!(main_non_title
        .iter()
        .all(|body| request_model(body) == TEST_MODEL));
    assert!(
        is_general_child_request(&main_non_title[1]),
        "an unknown general model falls back to the chat model/provider"
    );
    assert_eq!(non_title_requests(&general_provider).len(), 0);
    let fallback_child = runtime
        .list_sessions()
        .await
        .expect("list sessions")
        .into_iter()
        .find(|session| session.parent_id == Some(first.session_id))
        .expect("fallback general child session");
    assert_eq!(fallback_child.model_id, TEST_MODEL);
    assert_eq!(fallback_child.mode, AgentMode::Build);

    // Missing provider key: a valid catalog id is persisted, startup succeeds
    // and the General child still runs on the chat model until the provider is
    // connected. Explore/title/compaction stay untouched.
    let accepted = runtime
        .set_general_model(Some(" general-model "))
        .await
        .expect("persist keyless general model");
    assert_eq!(accepted.general_model.as_deref(), Some("general-model"));
    assert_eq!(accepted.subagent_model, None);
    runtime.new_session().await.expect("second session");
    let second = runtime
        .send_prompt("fallback after missing key")
        .await
        .expect("second prompt");
    wait_for_turn_finished(&sink, second.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 6);
    assert!(main_non_title[3..]
        .iter()
        .all(|body| request_model(body) == TEST_MODEL));
    assert!(
        is_general_child_request(&main_non_title[4]),
        "a general model without a provider key falls back to the chat model"
    );
    assert_eq!(non_title_requests(&general_provider).len(), 0);

    runtime.shutdown().await;
    main_provider.shutdown().await;
    general_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn general_model_project_override_wins_over_the_global_setting_at_runtime() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::new(general_tool_turn("use the project general model")),
        ScriptedTurn::new(text_turn("Project override general summary")),
        ScriptedTurn::new(text_turn("Project override parent answer")),
    ])
    .await;
    let general_provider = MockProvider::start(Vec::new()).await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = general_provider_fixture(
        &main_provider,
        &general_provider,
        &agent_provider,
        &title_provider,
        None,
        Some("general-model"),
    );
    // Project `[agents.general] model = "cheap-model"` (a main-provider model)
    // wins over the saved global `general-model` at runtime; the overview still
    // reports the global preference and the project config is never rewritten.
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config");
    std::fs::write(
        &fixture.paths.project_config,
        format!("{project_before}\n[agents.general]\nmodel = \"{CHEAP_MODEL}\"\n"),
    )
    .expect("write project general override");
    let (runtime, sink) = start_runtime(&fixture).await;
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview")
            .general_model
            .as_deref(),
        Some("general-model"),
        "the overview reports the global preference, not the project override"
    );
    let sent = runtime
        .send_prompt("use the project general model")
        .await
        .expect("prompt");
    wait_for_turn_finished(&sink, sent.session_id, EVENT_TIMEOUT).await;
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 3);
    assert_eq!(
        request_model(&main_non_title[1]),
        CHEAP_MODEL,
        "the project [agents.general] model wins over the global general-model"
    );
    assert!(is_general_child_request(&main_non_title[1]));
    assert_eq!(
        non_title_requests(&general_provider).len(),
        0,
        "the global general provider is not used while a project override wins"
    );
    let child = runtime
        .list_sessions()
        .await
        .expect("list sessions")
        .into_iter()
        .find(|session| session.parent_id == Some(sent.session_id))
        .expect("project-override general child session");
    assert_eq!(child.model_id, CHEAP_MODEL);
    assert_eq!(child.mode, AgentMode::Build);
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        format!("{project_before}\n[agents.general]\nmodel = \"{CHEAP_MODEL}\"\n"),
        "runtime resolution never rewrites the project config"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    general_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn general_model_command_refuses_busy_unknown_and_rolls_back_a_failed_rebuild() {
    let main_provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("slow reply"), Duration::from_millis(600)),
        ScriptedTurn::new(text_turn("After cancel")),
    ])
    .await;
    let general_provider = MockProvider::start(Vec::new()).await;
    let agent_provider = MockProvider::start(Vec::new()).await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = general_provider_fixture(
        &main_provider,
        &general_provider,
        &agent_provider,
        &title_provider,
        Some("agent-model"),
        Some("general-model"),
    );
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config");
    let config_before =
        std::fs::read_to_string(&fixture.paths.global_config).expect("read global config");
    let (runtime, _sink) = start_runtime(&fixture).await;
    let overview = runtime.settings_overview().await.expect("overview");
    assert_eq!(overview.general_model.as_deref(), Some("general-model"));
    assert_eq!(overview.subagent_model.as_deref(), Some("agent-model"));
    assert_eq!(overview.title_model, None);

    // --- unknown model: clean error, nothing written --------------------------
    let unknown = runtime
        .set_general_model(Some("ghost-model"))
        .await
        .expect_err("unknown general model");
    assert!(
        unknown.contains("unknown general subagent model `ghost-model`"),
        "{unknown}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        config_before,
        "a rejected general model never writes the config"
    );

    // --- length / control-character validation, nothing written ----------------
    let long = "a".repeat(201);
    let too_long = runtime
        .set_general_model(Some(&long))
        .await
        .expect_err("too-long general model");
    assert!(too_long.contains("characters or fewer"), "{too_long}");
    let control = runtime
        .set_general_model(Some("bad\nmodel"))
        .await
        .expect_err("control-character general model");
    assert!(control.contains("control characters"), "{control}");
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        config_before,
        "invalid general model input never writes the config"
    );

    // --- busy turn: refused cleanly, config and preference untouched ----------
    runtime
        .send_prompt("slow turn")
        .await
        .expect("start slow turn");
    tokio::time::sleep(Duration::from_millis(60)).await;
    let busy_error = runtime
        .set_general_model(None)
        .await
        .expect_err("busy general model change");
    assert!(
        busy_error.contains("Cannot change the general subagent model while a turn is running"),
        "{busy_error}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        config_before,
        "a refused busy change leaves the config untouched"
    );
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview while busy")
            .general_model
            .as_deref(),
        Some("general-model"),
        "a refused busy change leaves the saved preference untouched"
    );
    runtime.cancel_turn().await.expect("cancel slow turn");
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // --- failed rebuild: previous config text restored, old runtime kept ------
    let before_rollback = runtime
        .bootstrap()
        .await
        .expect("bootstrap before rollback");
    let mut broken: toml::Table = toml::from_str(&config_before).expect("parse original config");
    broken.insert(
        "reasoning_effort".to_owned(),
        toml::Value::String("bogus".to_owned()),
    );
    let broken_text =
        crate::setup::serialize_global_config(&broken).expect("serialize broken config");
    std::fs::write(&fixture.paths.global_config, &broken_text).expect("write broken config");
    let failed = runtime
        .set_general_model(Some("cheap-model"))
        .await
        .expect_err("failed rebuild");
    assert!(
        failed.contains("failed to apply the general subagent model"),
        "{failed}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config after rollback"),
        broken_text,
        "failed rebuild restores the previous config text"
    );
    let after_rollback = runtime.bootstrap().await.expect("old runtime still works");
    assert_eq!(
        after_rollback.session.as_ref().map(|session| session.id),
        before_rollback.session.as_ref().map(|session| session.id),
        "the active session is preserved after rollback"
    );
    assert_eq!(
        after_rollback.messages.len(),
        before_rollback.messages.len(),
        "the transcript is preserved after rollback"
    );
    assert_eq!(after_rollback.model_id, before_rollback.model_id);
    assert_eq!(after_rollback.mode, before_rollback.mode);
    assert_eq!(
        runtime
            .settings_overview()
            .await
            .expect("overview after rollback")
            .general_model
            .as_deref(),
        Some("general-model"),
        "the rolled-back preference is still reported"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "rollback never touches the project config"
    );

    // --- repair the config, then set / no-op / clear through the command -------
    std::fs::write(&fixture.paths.global_config, &config_before).expect("restore valid config");
    let switched = runtime
        .set_general_model(Some(" cheap-model "))
        .await
        .expect("set general model after repair");
    assert_eq!(switched.general_model.as_deref(), Some("cheap-model"));
    assert_eq!(
        switched.subagent_model.as_deref(),
        Some("agent-model"),
        "setting the general model preserves the explore model"
    );
    assert_eq!(switched.title_model, None);
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    let agents = raw
        .get("agents")
        .and_then(toml::Value::as_table)
        .expect("agents table");
    assert_eq!(
        agents
            .get("general")
            .and_then(toml::Value::as_table)
            .and_then(|general| general.get("model"))
            .and_then(toml::Value::as_str),
        Some("cheap-model"),
        "the trimmed id is written under [agents.general] model"
    );
    assert_eq!(
        agents
            .get("explore")
            .and_then(toml::Value::as_table)
            .and_then(|explore| explore.get("model"))
            .and_then(toml::Value::as_str),
        Some("agent-model"),
        "the existing [agents.explore] model is preserved"
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert!(raw.get("permissions").is_some());
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "setting the general model never touches the project config"
    );

    let switched_text =
        std::fs::read_to_string(&fixture.paths.global_config).expect("read switched config");
    let again = runtime
        .set_general_model(Some("cheap-model"))
        .await
        .expect("no-op general set");
    assert_eq!(again.general_model.as_deref(), Some("cheap-model"));
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
        switched_text,
        "selecting the already-saved general model is a no-op"
    );

    let cleared = runtime
        .set_general_model(Some("   "))
        .await
        .expect("clear general model");
    assert_eq!(cleared.general_model, None);
    assert_eq!(
        cleared.subagent_model.as_deref(),
        Some("agent-model"),
        "clearing General leaves Explore configured"
    );
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    let agents = raw
        .get("agents")
        .and_then(toml::Value::as_table)
        .expect("agents table kept for explore");
    assert!(
        agents.get("general").is_none(),
        "Automatic removes [agents.general] model and prunes the empty table"
    );
    assert!(agents.get("explore").is_some());
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me"),
        "clearing the general model preserves unrelated keys"
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert!(
        raw.get("permissions").is_some(),
        "clearing the general model preserves permissions"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("read project config"),
        project_before,
        "clearing the general model never touches the project config"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    general_provider.shutdown().await;
    agent_provider.shutdown().await;
    title_provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T19: permission pattern rules (live engine apply)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_pattern_rules_are_editable_applied_live_and_preserve_state() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("git --version")),
        ScriptedTurn::new(text_turn("Git allowed done.")),
        ScriptedTurn::new(bash_tool_turn("git --version")),
        ScriptedTurn::new(text_turn("Git asked done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config parent"),
    )
    .expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        r#"reasoning_effort = "high"
future_key = "keep-me"

[permissions]
read = "allow"
shell = "ask"

[permissions.glob]
"**/*.rs" = "deny"

[permissions.edit]
"src/**" = "allow"
"#,
    )
    .expect("seed permissions config");
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config before");
    let (runtime, sink) = start_runtime(&fixture).await;
    let created = runtime.new_session().await.expect("session");
    runtime
        .rename_session("Pattern session")
        .await
        .expect("rename");
    let before = runtime.bootstrap().await.expect("bootstrap before");

    // Add `git *` allow to `shell = "ask"`: the shorthand becomes the catch-all
    // `* = ask`, the new specific rule joins the table, and other actions/keys
    // stay untouched.
    let added = runtime
        .add_permission_rule("shell", "git *", "allow")
        .await
        .expect("add shell pattern");
    let shell = added
        .permissions
        .iter()
        .find(|row| row.action == "shell")
        .expect("shell row");
    assert_eq!(shell.effect, "ask");
    assert!(shell.has_pattern_rules);
    assert_eq!(shell.pattern_count, 2);
    assert_eq!(
        shell
            .rules
            .iter()
            .map(|rule| (
                rule.action.as_str(),
                rule.pattern.as_str(),
                rule.effect.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![("shell", "*", "ask"), ("shell", "git *", "allow")]
    );
    let after_add = runtime.bootstrap().await.expect("bootstrap after add");
    assert_eq!(
        after_add.session.as_ref().map(|session| session.id),
        before.session.as_ref().map(|session| session.id),
        "active session preserved"
    );
    assert_eq!(
        after_add
            .session
            .as_ref()
            .map(|session| session.title.as_str()),
        Some("Pattern session")
    );
    assert_eq!(after_add.model_id, before.model_id);
    assert_eq!(after_add.mode, before.mode);

    // Adding the exact same rule again is a no-op overview.
    let raw_before_noop = std::fs::read_to_string(&fixture.paths.global_config).expect("config");
    runtime
        .add_permission_rule("shell", "git *", "allow")
        .await
        .expect("duplicate add is a no-op");
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config"),
        raw_before_noop,
        "a no-op add does not rewrite the config"
    );

    // Validation errors are clean and leave the config untouched.
    for (action, pattern, effect, expected) in [
        ("shell", "", "allow", "Enter a permission pattern"),
        ("shell", "   ", "allow", "Enter a permission pattern"),
        ("shell", "[", "allow", "pattern"),
        ("shell", "git *", "always", "unknown permission effect"),
        ("plugin", "git *", "allow", "unknown permission action"),
    ] {
        let error = runtime
            .add_permission_rule(action, pattern, effect)
            .await
            .expect_err("invalid rule rejected");
        assert!(error.contains(expected), "`{pattern}`: {error}");
    }
    let stale_remove = runtime
        .remove_permission_rule("shell", "git *", "deny")
        .await
        .expect_err("stale effect remove");
    assert!(
        stale_remove.contains("is `allow`, not `deny`"),
        "{stale_remove}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config"),
        raw_before_noop,
        "failed rule edits never mutate the config"
    );

    // Live engine: with `* ask` + `git *` allow, a bash tool call running
    // `git --version` is allowed silently (no permission prompt).
    let prompts_before = sink
        .events()
        .iter()
        .filter(|event| matches!(event, AgentEvent::PermissionRequested { .. }))
        .count();
    runtime
        .send_prompt("run git version")
        .await
        .expect("send allowed git");
    wait_for_turn_finished(&sink, created.session.id, EVENT_TIMEOUT).await;
    let after_git_allowed = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let prompts_after = sink
        .events()
        .iter()
        .filter(|event| matches!(event, AgentEvent::PermissionRequested { .. }))
        .count();
    assert_eq!(
        prompts_after, prompts_before,
        "a shell pattern rule allow must not raise a permission prompt"
    );
    let git_result = after_git_allowed
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::ToolResult {
                output, is_error, ..
            } => Some((output.clone(), *is_error)),
            _ => None,
        })
        .find(|(output, _)| output.contains("git version"))
        .expect("bash tool ran git --version");
    assert!(
        !git_result.1,
        "allowed git command is not an error: {git_result:?}"
    );

    // Remove the specific rule: the catch-all `* ask` remains.
    let removed = runtime
        .remove_permission_rule("shell", "git *", "allow")
        .await
        .expect("remove shell pattern");
    let shell = removed
        .permissions
        .iter()
        .find(|row| row.action == "shell")
        .expect("shell row");
    assert_eq!(shell.effect, "ask");
    assert_eq!(
        shell
            .rules
            .iter()
            .map(|rule| (rule.pattern.as_str(), rule.effect.as_str()))
            .collect::<Vec<_>>(),
        vec![("*", "ask")]
    );

    // Live engine again: `git --version` now hits the catch-all ask and raises
    // a real permission prompt for the shell action; deny it and the turn ends.
    runtime
        .send_prompt("run git version again")
        .await
        .expect("send asked git");
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("removed pattern restores the ask prompt");
    let request = match requested {
        AgentEvent::PermissionRequested { request } => request,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(request.action, PermissionAction::Shell);
    assert_eq!(request.target, "git --version");
    let answered = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Deny)
        .await
        .expect("deny git");
    assert!(answered);
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // Simple Allow/Ask/Deny still replaces all pattern rules for the action.
    let replaced = runtime
        .set_permission("shell", "deny")
        .await
        .expect("set shell deny");
    let shell = replaced
        .permissions
        .iter()
        .find(|row| row.action == "shell")
        .expect("shell row");
    assert_eq!(shell.effect, "deny");
    assert!(!shell.has_pattern_rules);
    assert_eq!(shell.pattern_count, 0);
    assert!(shell.rules.is_empty());

    // Everything else was preserved: other actions' rules, unrelated global keys,
    // project config, active session/transcript, model and mode.
    let raw: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("read config"),
    )
    .expect("parse config");
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    let permissions = raw
        .get("permissions")
        .and_then(toml::Value::as_table)
        .expect("permissions table");
    assert_eq!(
        permissions.get("shell").and_then(toml::Value::as_str),
        Some("deny")
    );
    assert_eq!(
        permissions.get("read").and_then(toml::Value::as_str),
        Some("allow")
    );
    assert_eq!(
        permissions
            .get("glob")
            .and_then(toml::Value::as_table)
            .and_then(|table| table.get("**/*.rs"))
            .and_then(toml::Value::as_str),
        Some("deny")
    );
    assert_eq!(
        permissions
            .get("edit")
            .and_then(toml::Value::as_table)
            .and_then(|table| table.get("src/**"))
            .and_then(toml::Value::as_str),
        Some("allow")
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config"),
        project_before,
        "project config is never touched"
    );
    let after = runtime.bootstrap().await.expect("bootstrap after");
    assert_eq!(
        after.session.as_ref().map(|session| session.id),
        Some(created.session.id)
    );
    assert_eq!(
        after.session.as_ref().map(|session| session.title.as_str()),
        Some("Pattern session")
    );
    assert_eq!(after.model_id, before.model_id);
    assert_eq!(after.mode, before.mode);
    assert!(!after.busy);

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T13: MCP management IPC wire shape
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_management_ipc_commands_are_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    seed_settings_global_config(&fixture);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `upsert_mcp_server` takes `{ input: { ...camelCase form keys } }` and
    // resolves with the refreshed overview. New stdio server + env secret.
    let added = invoke_ipc(
        &webview,
        "upsert_mcp_server",
        json!({
            "input": {
                "name": "ipc",
                "transport": "stdio",
                "command": "ipc-mcp",
                "args": ["--stdio"],
                "env": [{"key": "IPC_SECRET", "value": "ipc-secret-value"}],
                "enabled": true
            }
        }),
    )
    .expect("upsert_mcp_server IPC ok");
    let rows = added["mcp_servers"].as_array().expect("mcp array");
    let names: Vec<&str> = rows.iter().filter_map(|row| row["name"].as_str()).collect();
    assert_eq!(names, vec!["demo", "ipc", "remote"]);
    let ipc = rows
        .iter()
        .find(|row| row["name"] == "ipc")
        .expect("ipc row");
    assert_eq!(ipc["transport"], "stdio");
    assert_eq!(ipc["summary"], "ipc-mcp --stdio");
    assert_eq!(ipc["command"], "ipc-mcp");
    assert_eq!(ipc["args"], json!(["--stdio"]));
    assert_eq!(ipc["env_keys"], json!(["IPC_SECRET"]));
    assert_eq!(ipc["enabled"], true);
    let wire = added.to_string();
    assert!(
        !wire.contains("ipc-secret-value") && !wire.contains("super-secret"),
        "IPC overview never returns env/header values: {wire}"
    );
    assert!(
        wire.contains("IPC_SECRET") && wire.contains("DEMO_SECRET"),
        "key names are exposed for the edit form: {wire}"
    );
    let raw = read_global_config(&fixture.paths.global_config).expect("config after add");
    let entry = mcp_servers_table(&raw)
        .and_then(|servers| servers.get("ipc"))
        .and_then(toml::Value::as_table)
        .expect("ipc table");
    assert_eq!(
        entry.get("command").and_then(toml::Value::as_str),
        Some("ipc-mcp")
    );
    assert_eq!(
        entry
            .get("env")
            .and_then(toml::Value::as_table)
            .and_then(|env| env.get("IPC_SECRET"))
            .and_then(toml::Value::as_str),
        Some("ipc-secret-value")
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high"),
        "unrelated keys preserved over IPC"
    );
    assert!(
        mcp_servers_table(&raw)
            .and_then(|servers| servers.get("demo"))
            .is_some()
            && mcp_servers_table(&raw)
                .and_then(|servers| servers.get("remote"))
                .is_some(),
        "other servers preserved"
    );

    // Edit over IPC: `originalName` targets the existing entry, blank value keeps
    // the stored secret, args are replaced.
    let edited = invoke_ipc(
        &webview,
        "upsert_mcp_server",
        json!({
            "input": {
                "name": "ipc",
                "originalName": "ipc",
                "transport": "stdio",
                "command": "ipc-mcp",
                "args": ["--stdio", "--v2"],
                "env": [{"key": "IPC_SECRET", "value": ""}],
                "enabled": true
            }
        }),
    )
    .expect("edit MCP server IPC ok");
    let ipc = edited["mcp_servers"]
        .as_array()
        .expect("mcp")
        .iter()
        .find(|row| row["name"] == "ipc")
        .expect("ipc row");
    assert_eq!(ipc["summary"], "ipc-mcp --stdio --v2");
    assert_eq!(ipc["env_keys"], json!(["IPC_SECRET"]));
    let raw = read_global_config(&fixture.paths.global_config).expect("config after edit");
    assert_eq!(
        mcp_servers_table(&raw)
            .and_then(|servers| servers.get("ipc"))
            .and_then(toml::Value::as_table)
            .and_then(|entry| entry.get("env"))
            .and_then(toml::Value::as_table)
            .and_then(|env| env.get("IPC_SECRET"))
            .and_then(toml::Value::as_str),
        Some("ipc-secret-value"),
        "blank env value keeps the stored secret"
    );

    // `set_mcp_server_enabled` takes `{ name, enabled }`.
    let disabled = invoke_ipc(
        &webview,
        "set_mcp_server_enabled",
        json!({"name": "ipc", "enabled": false}),
    )
    .expect("set_mcp_server_enabled IPC ok");
    let ipc = disabled["mcp_servers"]
        .as_array()
        .expect("mcp")
        .iter()
        .find(|row| row["name"] == "ipc")
        .expect("ipc row");
    assert_eq!(ipc["enabled"], false);
    assert_eq!(ipc["env_keys"], json!(["IPC_SECRET"]));
    let raw = read_global_config(&fixture.paths.global_config).expect("config after disable");
    let entry = mcp_servers_table(&raw)
        .and_then(|servers| servers.get("ipc"))
        .and_then(toml::Value::as_table)
        .expect("ipc table");
    assert_eq!(
        entry.get("enabled").and_then(toml::Value::as_bool),
        Some(false)
    );
    assert_eq!(
        entry.get("command").and_then(toml::Value::as_str),
        Some("ipc-mcp"),
        "disable keeps connection config"
    );
    let enabled = invoke_ipc(
        &webview,
        "set_mcp_server_enabled",
        json!({"name": "ipc", "enabled": true}),
    )
    .expect("re-enable MCP server IPC ok");
    let ipc = enabled["mcp_servers"]
        .as_array()
        .expect("mcp")
        .iter()
        .find(|row| row["name"] == "ipc")
        .expect("ipc row");
    assert_eq!(ipc["enabled"], true);

    // Invalid input and missing servers reject cleanly and leave the config as-is.
    let before_invalid =
        std::fs::read_to_string(&fixture.paths.global_config).expect("config before invalid");
    let bad_name = invoke_ipc(
        &webview,
        "upsert_mcp_server",
        json!({"input": {"name": "Bad Name", "transport": "stdio", "command": "x"}}),
    )
    .expect_err("bad name over IPC");
    let bad_name = bad_name.as_str().unwrap_or_default().to_owned();
    assert!(
        bad_name.contains("server name") || bad_name.contains("Server name"),
        "{bad_name}"
    );
    let bad_url = invoke_ipc(
        &webview,
        "upsert_mcp_server",
        json!({"input": {"name": "web", "transport": "http", "url": "ftp://mcp.example.test/mcp"}}),
    )
    .expect_err("bad url over IPC");
    assert!(
        bad_url.as_str().unwrap_or_default().contains("http://"),
        "{bad_url}"
    );
    let collision = invoke_ipc(
        &webview,
        "upsert_mcp_server",
        json!({"input": {"name": "ipc", "transport": "stdio", "command": "dup-mcp"}}),
    )
    .expect_err("collision over IPC");
    assert!(
        collision
            .as_str()
            .unwrap_or_default()
            .contains("already exists"),
        "{collision}"
    );
    let missing_toggle = invoke_ipc(
        &webview,
        "set_mcp_server_enabled",
        json!({"name": "ghost", "enabled": true}),
    )
    .expect_err("missing toggle over IPC");
    assert!(
        missing_toggle
            .as_str()
            .unwrap_or_default()
            .contains("was not found"),
        "{missing_toggle}"
    );
    let missing_delete = invoke_ipc(&webview, "delete_mcp_server", json!({"name": "ghost"}))
        .expect_err("missing delete over IPC");
    assert!(
        missing_delete
            .as_str()
            .unwrap_or_default()
            .contains("was not found"),
        "{missing_delete}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after invalid"),
        before_invalid,
        "rejected IPC calls never write the config"
    );

    // `delete_mcp_server` takes `{ name }` and removes only that server.
    let removed = invoke_ipc(&webview, "delete_mcp_server", json!({"name": "ipc"}))
        .expect("delete_mcp_server IPC ok");
    let names: Vec<&str> = removed["mcp_servers"]
        .as_array()
        .expect("mcp")
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert_eq!(names, vec!["demo", "remote"]);
    let raw = read_global_config(&fixture.paths.global_config).expect("config after delete");
    assert!(mcp_servers_table(&raw)
        .and_then(|servers| servers.get("ipc"))
        .is_none());
    let config_text =
        std::fs::read_to_string(&fixture.paths.global_config).expect("config text after delete");
    assert!(
        !config_text.contains("ipc-secret-value"),
        "removed server's secret deleted: {config_text}"
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T7: custom OpenAI-compatible providers (complete_setup_with_custom)
// ---------------------------------------------------------------------------

struct CustomSetupFixture {
    _root: TempDir,
    workspace: PathBuf,
    paths: ConfigPaths,
    state_root: PathBuf,
}

impl CustomSetupFixture {
    fn new() -> Self {
        let root = TempDir::new().expect("create temp root");
        let workspace = root.path().join("workspace");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_root = root.path().join("state-home");
        for dir in [&workspace, &config_home, &data_home, &state_root] {
            std::fs::create_dir_all(dir).expect("create temp directory");
        }
        // No `with_model_catalog` override: the bundled catalog + user overlay
        // (`<config dir>/models.toml`) are what onboarding and the runtime see.
        let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace);
        Self {
            _root: root,
            workspace,
            paths,
            state_root,
        }
    }

    fn options(&self) -> DesktopOptions {
        DesktopOptions::for_workspace(&self.workspace)
            .with_paths(self.paths.clone())
            .with_state_root(&self.state_root)
    }

    fn workspace_arg(&self) -> String {
        self.workspace.to_string_lossy().into_owned()
    }

    fn custom_input(
        &self,
        base_url: &str,
        id: &str,
        model_ids: &[&str],
        context_window: Option<u32>,
    ) -> crate::setup::CustomProviderInput {
        serde_json::from_value(json!({
            "id": id,
            "baseUrl": base_url,
            "apiKey": null,
            "modelIds": model_ids,
            "contextWindow": context_window,
        }))
        .expect("camelCase CustomProviderInput deserializes")
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_setup_with_custom_provider_saves_user_catalog_and_runs_the_custom_model() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(openai_text_turn("Custom model works.")),
        ScriptedTurn::new(openai_text_turn("Second custom model works.")),
    ])
    .await;
    let fixture = CustomSetupFixture::new();
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;

    // Before setup the runtime is not configured.
    assert!(runtime.bootstrap().await.is_err());

    // Bad inputs are validated BEFORE any write: bundled-id collision, bad URL,
    // empty models, bad context window.
    let base = format!("{}/v1", provider.base_url.trim_end_matches('/'));
    for (input, needle) in [
        (
            fixture.custom_input(&base, "google", &["my-model"], None),
            "built-in provider",
        ),
        (
            fixture.custom_input("ftp://example.com/v1", "local", &["my-model"], None),
            "http://",
        ),
        (
            fixture.custom_input(&base, "local", &[], None),
            "at least one model ID",
        ),
        (
            fixture.custom_input(&base, "local", &["my-model"], Some(10)),
            "1,024",
        ),
    ] {
        let error = runtime
            .complete_setup_with_custom(
                "local",
                "my-model",
                None,
                &fixture.workspace_arg(),
                Some(input),
            )
            .await
            .expect_err("invalid custom provider");
        assert!(error.contains(needle), "expected `{needle}` in: {error}");
        assert!(
            !fixture.paths.user_model_catalog().exists(),
            "no overlay written on validation error"
        );
        assert!(
            !fixture.paths.global_config.exists(),
            "no global config written on validation error"
        );
        assert!(
            !fixture.paths.auth_file.exists(),
            "no auth written on validation error"
        );
    }

    // Create the first custom provider without an API key (local endpoint).
    let input = fixture.custom_input(
        &base,
        "Ollama",
        &["llama3.1:8b", "qwen2.5-coder:32b"],
        Some(65_536),
    );
    let snapshot = runtime
        .complete_setup_with_custom(
            "ollama",
            "llama3.1:8b",
            None,
            &fixture.workspace_arg(),
            Some(input),
        )
        .await
        .expect("custom setup succeeds");
    assert_eq!(snapshot.model_id, "llama3.1:8b");
    assert_eq!(snapshot.mode, AgentMode::Build);
    assert!(!snapshot.busy);
    assert!(
        snapshot
            .models
            .iter()
            .any(|model| model.id == "llama3.1:8b"),
        "custom model in snapshot catalog"
    );
    assert!(
        snapshot
            .models
            .iter()
            .any(|model| model.id == "claude-fable-5-2"),
        "bundled catalog still present"
    );

    // User overlay written next to the global config; bundled providers are not copied into it.
    let overlay_text = std::fs::read_to_string(fixture.paths.user_model_catalog())
        .expect("user models.toml exists");
    let overlay: opencode_core::model::ModelCatalog =
        toml::from_str(&overlay_text).expect("overlay parses");
    assert_eq!(overlay.providers.len(), 1);
    assert_eq!(overlay.providers[0].id, "ollama");
    assert_eq!(overlay.providers[0].base_url, base);
    assert_eq!(overlay.providers[0].api_key_env, "OLLAMA_API_KEY");
    let custom_model = overlay
        .model("llama3.1:8b")
        .expect("custom model persisted");
    assert_eq!(custom_model.provider, "ollama");
    assert_eq!(custom_model.context_window, 65_536);
    assert_eq!(custom_model.max_output, 16_384);
    assert!(overlay.provider("anthropic").is_none());

    // Global config: default_model + safe permissions; auth: local placeholder key.
    let global: toml::Table = toml::from_str(
        &std::fs::read_to_string(&fixture.paths.global_config).expect("global config"),
    )
    .expect("parses");
    assert_eq!(
        global.get("default_model").and_then(toml::Value::as_str),
        Some("llama3.1:8b")
    );
    assert_eq!(
        fixture
            .paths
            .auth_store()
            .stored_api_key("ollama")
            .expect("auth read"),
        Some(crate::setup::CUSTOM_LOCAL_KEY_PLACEHOLDER.to_owned())
    );

    // Setup info reflects the custom provider as key-optional and lists its models.
    let info = runtime.setup_info().await.expect("setup info");
    let custom = info
        .providers
        .iter()
        .find(|p| p.id == "ollama")
        .expect("custom provider in setup info");
    assert!(custom.custom);
    assert!(!custom.key_required);
    assert_eq!(custom.recommended_model, "llama3.1:8b");
    assert_eq!(custom.models.len(), 2);
    assert_eq!(custom.models[0].context_window, 65_536);
    assert!(!custom.models[0].reasoning);
    assert_eq!(custom.key_source, KeySource::Stored);
    assert_eq!(info.providers.len(), 15, "14 bundled + 1 custom");
    assert_eq!(info.preferred_provider.as_deref(), Some("ollama"));

    // The live runtime actually uses the custom OpenAI-compatible endpoint.
    runtime.new_session().await.expect("new session");
    runtime
        .send_prompt("hello custom model")
        .await
        .expect("send prompt");
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let assistant: String = after
        .messages
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        assistant.contains("Custom model works."),
        "custom endpoint answered: {assistant}"
    );

    // A second custom provider is appended; the first custom entry is preserved,
    // a real key is saved, and the runtime switches to the new model.
    let second = fixture.custom_input(&base, "my-gateway", &["gw-model"], None);
    let snapshot = runtime
        .complete_setup_with_custom(
            "my-gateway",
            "gw-model",
            Some("  sk-gateway-key  "),
            &fixture.workspace_arg(),
            Some(second),
        )
        .await
        .expect("second custom provider");
    assert_eq!(snapshot.model_id, "gw-model");
    let overlay: opencode_core::model::ModelCatalog = toml::from_str(
        &std::fs::read_to_string(fixture.paths.user_model_catalog()).expect("overlay"),
    )
    .expect("parses");
    assert_eq!(overlay.providers.len(), 2);
    assert!(
        overlay.provider("ollama").is_some(),
        "first custom provider preserved"
    );
    assert!(overlay.provider("my-gateway").is_some());
    assert!(overlay.model("llama3.1:8b").is_some());
    assert!(overlay.model("gw-model").is_some());
    assert_eq!(
        fixture
            .paths
            .auth_store()
            .stored_api_key("my-gateway")
            .expect("auth"),
        Some("sk-gateway-key".to_owned())
    );
    let info = runtime
        .setup_info()
        .await
        .expect("setup info after second custom");
    assert_eq!(info.providers.len(), 16, "14 bundled + 2 custom");
    assert_eq!(info.preferred_provider.as_deref(), Some("my-gateway"));
    let after_second = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(after_second.model_id, "gw-model");
    assert!(
        after_second.session.is_none(),
        "setup opens a fresh workbench state with the new default model"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test]
async fn complete_setup_ipc_accepts_the_camel_case_custom_provider_payload() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = CustomSetupFixture::new();
    let base = format!("{}/v1", provider.base_url.trim_end_matches('/'));
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    match invoke_ipc(
        &webview,
        "complete_setup",
        json!({
            "provider": "ollama",
            "model": "llama3.1:8b",
            "apiKey": null,
            "workspace": fixture.workspace_arg(),
            "customProvider": {
                "id": "ollama",
                "baseUrl": base,
                "apiKey": null,
                "modelIds": ["llama3.1:8b", "qwen2.5-coder:32b"],
                "contextWindow": 65536
            }
        }),
    ) {
        Ok(snapshot) => {
            assert_eq!(snapshot["model_id"], "llama3.1:8b");
            assert_eq!(snapshot["mode"], "build");
            assert!(snapshot["models"]
                .as_array()
                .expect("models")
                .iter()
                .any(|model| model["id"] == "llama3.1:8b"));
        }
        Err(error) => panic!("complete_setup IPC with customProvider failed: {error}"),
    }

    let info = invoke_ipc(&webview, "get_setup_info", json!({})).expect("get_setup_info IPC");
    let providers = info["providers"].as_array().expect("providers");
    let custom = providers
        .iter()
        .find(|p| p["id"] == "ollama")
        .expect("custom provider over IPC");
    assert_eq!(custom["custom"], true);
    assert_eq!(custom["key_required"], false);
    assert_eq!(custom["recommended_model"], "llama3.1:8b");
    assert_eq!(custom["key_source"], "stored");
    assert_eq!(custom["models"][0]["context_window"], 65_536);
    assert_eq!(custom["models"][0]["reasoning"], false);
    assert_eq!(custom["models"][1]["id"], "qwen2.5-coder:32b");
    assert_eq!(providers.len(), 15);
    // Bundled provider rows carry key_required: true and are not marked custom.
    let anthropic = providers
        .iter()
        .find(|p| p["id"] == "anthropic")
        .expect("anthropic over IPC");
    assert_eq!(anthropic["key_required"], true);
    assert_eq!(anthropic["custom"], false);
    assert_eq!(anthropic["models"][0]["id"], "claude-fable-5-2");
    assert_eq!(anthropic["models"][0]["reasoning"], true);

    // A bad customProvider payload rejects cleanly over IPC with the host's message.
    let error = invoke_ipc(
        &webview,
        "complete_setup",
        json!({
            "provider": "google",
            "model": "gemini-4-neon",
            "apiKey": null,
            "workspace": fixture.workspace_arg(),
            "customProvider": { "id": "google", "baseUrl": "http://localhost:1234/v1", "apiKey": null, "modelIds": ["x"] }
        }),
    )
    .expect_err("built-in id rejected over IPC");
    assert!(
        error
            .as_str()
            .unwrap_or_default()
            .contains("built-in provider"),
        "unexpected IPC error: {error}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ===========================================================================
// T16 — OpenCode models require a real OpenCode API key (no keyless fallback)
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn complete_setup_opencode_requires_api_key_and_sends_the_saved_key() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("OpenCode reply."))]).await;
    let fixture = SetupFixture::with_opencode(&provider.base_url);
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = AppRuntime::start(fixture.options(), event_sink).await;

    // Onboarding: OpenCode requires a key and its zero-cost catalog models are
    // NOT advertised as free (they are only free inside OpenCode itself).
    let info = runtime.setup_info().await.expect("setup info");
    let opencode = info
        .providers
        .iter()
        .find(|p| p.id == "opencode")
        .expect("opencode setup provider");
    assert!(opencode.key_required);
    assert_eq!(opencode.label, "OpenCode");
    assert_eq!(opencode.key_source, crate::setup::KeySource::Missing);
    assert_eq!(opencode.recommended_model, "big-pickle");
    assert!(opencode.models.iter().all(|model| !model.free));
    assert_eq!(opencode.models[0].label, "Big Pickle");

    // No key, no env key: setup is refused before anything is written.
    let error = runtime
        .complete_setup("opencode", "big-pickle", None, &fixture.workspace_arg())
        .await
        .expect_err("keyless opencode setup must be refused");
    assert!(
        error.to_ascii_lowercase().contains("api key") || error.contains("OPENCODE_API_KEY"),
        "unexpected error: {error}"
    );
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("opencode")
            .expect("read auth"),
        None,
        "nothing may be saved without a key"
    );

    // A real key succeeds and is stored; the turn authenticates with that key
    // (never the shared public bearer).
    let snapshot = runtime
        .complete_setup(
            "opencode",
            "big-pickle",
            Some("sk-opencode-test"),
            &fixture.workspace_arg(),
        )
        .await
        .expect("keyed opencode setup succeeds");
    assert_eq!(snapshot.model_id, "big-pickle");
    assert_eq!(
        snapshot.workspace_path,
        opencode_core::normalize_path(&fixture.canonical_workspace())
    );
    assert_eq!(
        fixture
            .auth()
            .stored_api_key("opencode")
            .expect("read auth"),
        Some("sk-opencode-test".to_owned())
    );
    let config = std::fs::read_to_string(&fixture.paths.global_config).expect("config written");
    assert!(
        config.contains("default_model = \"big-pickle\""),
        "config: {config}"
    );

    runtime
        .send_prompt("Say hello with my OpenCode key")
        .await
        .expect("prompt accepted");
    let mut waited = 0u32;
    while provider.request_count() == 0 && waited < 100 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        waited += 1;
    }
    assert!(
        provider.request_count() >= 1,
        "mock provider saw the turn request"
    );
    let heads = provider.request_heads();
    assert!(
        heads.iter().any(|head| head
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-opencode-test")),
        "expected the saved OpenCode key, heads: {heads:?}"
    );
    assert!(
        !heads.iter().any(|head| head
            .to_ascii_lowercase()
            .contains("authorization: bearer public")),
        "the public bearer fallback must never be used: {heads:?}"
    );
    let bodies = provider.requests();
    assert!(
        bodies.iter().any(|body| body.contains("big-pickle")),
        "request body must name the selected OpenCode model: {bodies:?}"
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

// ===========================================================================
// T17 — Quick Open file search + read-only file viewer IPC wire
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_file_ipc_commands_search_and_read_are_registered_and_guarded() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(fixture.workspace.join("src")).expect("create src dir");
    fixture.write_workspace_file("src/App.tsx", "export function App() {\n  return 1;\n}\n");
    fixture.write_workspace_file("README.md", "# Demo\n");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `search_workspace_files` is registered, uses camelCase args and returns
    // snake_case `{path, name, dir}` rows from the real workspace index.
    let hits = invoke_ipc(
        &webview,
        "search_workspace_files",
        json!({"query": "App", "limit": 10}),
    )
    .expect("search_workspace_files IPC");
    let rows = hits.as_array().expect("rows array");
    assert_eq!(rows[0]["path"], "src/App.tsx");
    assert_eq!(rows[0]["name"], "App.tsx");
    assert_eq!(rows[0]["dir"], "src");

    // `read_workspace_file` returns content + metadata for a workspace file.
    let file = invoke_ipc(
        &webview,
        "read_workspace_file",
        json!({"path": "src/App.tsx"}),
    )
    .expect("read_workspace_file IPC");
    assert_eq!(file["path"], "src/App.tsx");
    assert_eq!(file["language"], "TypeScript");
    assert_eq!(file["extension"], "tsx");
    assert_eq!(file["binary"], false);
    assert_eq!(file["truncated"], false);
    assert_eq!(file["content"], "export function App() {\n  return 1;\n}\n");

    // Paths escaping the workspace are rejected cleanly over IPC too.
    let error = invoke_ipc(
        &webview,
        "read_workspace_file",
        json!({"path": "../outside.txt"}),
    )
    .expect_err("outside path rejected over IPC");
    assert!(
        error.to_string().contains("outside the workspace"),
        "unexpected IPC error: {error}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ===========================================================================
// T59 — FileViewer image preview media IPC wire
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_media_ipc_command_is_registered_guarded_and_returns_base64() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(fixture.workspace.join("src")).expect("create src dir");
    let png: Vec<u8> = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01,
    ];
    std::fs::write(fixture.workspace.join("pixel.png"), &png).expect("write png");
    std::fs::write(fixture.workspace.join("notes.txt"), "plain text").expect("write txt");
    std::fs::write(fixture.workspace.join("broken.png"), "not an image").expect("write fake png");
    let outside = tempfile::tempdir().expect("outside");
    let secret = outside.path().join("secret.png");
    std::fs::write(&secret, &png).expect("outside png");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `read_workspace_media` is registered, uses camelCase args and returns the
    // snake_case `{path, name, mime, bytes, base64}` DTO for an allowlisted image.
    let media = invoke_ipc(
        &webview,
        "read_workspace_media",
        json!({"path": "pixel.png"}),
    )
    .expect("read_workspace_media IPC");
    assert_eq!(media["path"], "pixel.png");
    assert_eq!(media["name"], "pixel.png");
    assert_eq!(media["mime"], "image/png");
    assert_eq!(media["bytes"], png.len() as u64);
    let base64 = media["base64"].as_str().expect("base64 string");
    let decoded = crate::attachments::decode_base64(base64).expect("decoded png");
    assert_eq!(decoded, png);
    assert!(decoded.starts_with(&[0x89, b'P', b'N', b'G']));

    // Paths escaping the workspace are rejected cleanly over IPC too.
    let outside_path = secret.to_str().expect("outside path");
    for bad in [outside_path, "../outside/secret.png"] {
        let error = invoke_ipc(&webview, "read_workspace_media", json!({"path": bad}))
            .expect_err("outside media path rejected over IPC");
        assert!(
            error.to_string().contains("outside the workspace"),
            "unexpected IPC error for {bad}: {error}"
        );
    }

    // Unsupported extensions, missing files and content mismatches are clean
    // errors (no partial payload, no file bytes echoed in the error).
    let unsupported = invoke_ipc(
        &webview,
        "read_workspace_media",
        json!({"path": "notes.txt"}),
    )
    .expect_err("unsupported media type rejected over IPC");
    assert!(
        unsupported.to_string().contains("supported preview type"),
        "unexpected unsupported error: {unsupported}"
    );
    let missing = invoke_ipc(
        &webview,
        "read_workspace_media",
        json!({"path": "missing.png"}),
    )
    .expect_err("missing media rejected over IPC");
    assert!(
        missing.to_string().contains("was not found"),
        "unexpected missing error: {missing}"
    );
    let mismatch = invoke_ipc(
        &webview,
        "read_workspace_media",
        json!({"path": "broken.png"}),
    )
    .expect_err("mismatched media rejected over IPC");
    assert!(
        mismatch.to_string().contains("does not match"),
        "unexpected mismatch error: {mismatch}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ===========================================================================
// T83 — FileViewer audio/video/PDF media + live-refresh stat IPC wire
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workspace_media_t83_and_stat_ipc_commands_are_registered_guarded_and_typed() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    // Minimal valid magic for each new category.
    let mp3: Vec<u8> = b"ID3\x04\x00\x00\x00\x00\x00\x00\xff\xfb\x90\x00".to_vec();
    let mp4: Vec<u8> = vec![
        0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', 0x00, 0x00, 0x02,
        0x00, b'i', b's', b'o', b'm', b'm', b'p', b'4', b'2',
    ];
    let pdf: Vec<u8> = b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\n%%EOF\n".to_vec();
    std::fs::write(fixture.workspace.join("song.mp3"), &mp3).expect("write mp3");
    std::fs::write(fixture.workspace.join("movie.mp4"), &mp4).expect("write mp4");
    std::fs::write(fixture.workspace.join("doc.pdf"), &pdf).expect("write pdf");
    std::fs::write(fixture.workspace.join("broken.mp3"), "<html></html>").expect("write fake mp3");
    std::fs::write(fixture.workspace.join("notes.txt"), "plain text").expect("write txt");
    std::fs::create_dir_all(fixture.workspace.join("folder")).expect("create folder");
    let outside = tempfile::tempdir().expect("outside");
    let secret_pdf = outside.path().join("secret.pdf");
    std::fs::write(&secret_pdf, &pdf).expect("outside pdf");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `read_workspace_media` serves audio, video and PDF with the exact MIME,
    // decoded bytes and the `mtime_ms` field the refresh poll baseline uses.
    for (path, mime, raw) in [
        ("song.mp3", "audio/mpeg", &mp3),
        ("movie.mp4", "video/mp4", &mp4),
        ("doc.pdf", "application/pdf", &pdf),
    ] {
        let media = invoke_ipc(&webview, "read_workspace_media", json!({"path": path}))
            .unwrap_or_else(|error| panic!("read_workspace_media IPC for {path}: {error}"));
        assert_eq!(media["path"], path);
        assert_eq!(media["mime"], mime);
        assert_eq!(media["bytes"], raw.len() as u64);
        let mtime = media["mtime_ms"].as_u64().expect("mtime_ms integer");
        assert!(mtime > 0, "mtime_ms for {path}");
        let decoded =
            crate::attachments::decode_base64(media["base64"].as_str().expect("base64 string"))
                .expect("decoded media");
        assert_eq!(&decoded, raw);
    }
    // Mismatch, unsupported and outside paths are clean errors over IPC.
    let mismatch = invoke_ipc(
        &webview,
        "read_workspace_media",
        json!({"path": "broken.mp3"}),
    )
    .expect_err("mismatched audio rejected over IPC");
    assert!(
        mismatch
            .to_string()
            .contains("does not match its audio file type"),
        "unexpected mismatch error: {mismatch}"
    );
    let unsupported = invoke_ipc(
        &webview,
        "read_workspace_media",
        json!({"path": "notes.txt"}),
    )
    .expect_err("unsupported preview rejected over IPC");
    assert!(
        unsupported.to_string().contains("supported preview type"),
        "unexpected unsupported error: {unsupported}"
    );
    let outside_path = secret_pdf.to_str().expect("outside path");
    for bad in [outside_path, "../outside/secret.pdf"] {
        let error = invoke_ipc(&webview, "read_workspace_media", json!({"path": bad}))
            .expect_err("outside media rejected over IPC");
        assert!(
            error.to_string().contains("outside the workspace"),
            "unexpected IPC error for {bad}: {error}"
        );
    }

    // `workspace_file_stat` is registered and returns `{path, exists, size,
    // mtime_ms}` for a workspace file, matching the media DTO's mtime.
    let pdf_media = invoke_ipc(&webview, "read_workspace_media", json!({"path": "doc.pdf"}))
        .expect("doc.pdf media IPC");
    let stat = invoke_ipc(&webview, "workspace_file_stat", json!({"path": "doc.pdf"}))
        .expect("workspace_file_stat IPC");
    assert_eq!(stat["path"], "doc.pdf");
    assert_eq!(stat["exists"], true);
    assert_eq!(stat["size"], pdf.len() as u64);
    assert_eq!(stat["mtime_ms"], pdf_media["mtime_ms"]);
    assert!(stat["mtime_ms"].as_u64().expect("stat mtime") > 0);

    // A missing file and a directory are `exists: false` (not errors).
    let missing = invoke_ipc(
        &webview,
        "workspace_file_stat",
        json!({"path": "missing.pdf"}),
    )
    .expect("missing stat IPC");
    assert_eq!(missing["path"], "missing.pdf");
    assert_eq!(missing["exists"], false);
    assert_eq!(missing["size"], 0);
    assert_eq!(missing["mtime_ms"], 0);
    let folder = invoke_ipc(&webview, "workspace_file_stat", json!({"path": "folder"}))
        .expect("folder stat IPC");
    assert_eq!(folder["exists"], false);

    // Rewriting the file changes size and mtime for the next poll.
    let updated = b"%PDF-1.7\nupdated content\n%%EOF\n".to_vec();
    std::fs::write(fixture.workspace.join("doc.pdf"), &updated).expect("rewrite pdf");
    let after = invoke_ipc(&webview, "workspace_file_stat", json!({"path": "doc.pdf"}))
        .expect("stat after rewrite");
    assert_eq!(after["exists"], true);
    assert_eq!(after["size"], updated.len() as u64);
    assert!(
        after["mtime_ms"].as_u64().expect("after mtime")
            >= stat["mtime_ms"].as_u64().expect("before mtime")
    );

    // Stat keeps the same containment as read: outside/traversal rejected,
    // and (on Unix) a symlink escaping the workspace is rejected too.
    for bad in [outside_path, "../outside/secret.pdf"] {
        let error = invoke_ipc(&webview, "workspace_file_stat", json!({"path": bad}))
            .expect_err("outside stat rejected over IPC");
        assert!(
            error.to_string().contains("outside the workspace"),
            "unexpected stat error for {bad}: {error}"
        );
    }
    #[cfg(unix)]
    {
        let escape = fixture.workspace.join("escape.pdf");
        std::os::unix::fs::symlink(&secret_pdf, &escape).expect("escape symlink");
        let error = invoke_ipc(
            &webview,
            "workspace_file_stat",
            json!({"path": "escape.pdf"}),
        )
        .expect_err("escaping symlink stat rejected over IPC");
        assert!(
            error.to_string().contains("outside the workspace"),
            "unexpected symlink stat error: {error}"
        );
        let media_error = invoke_ipc(
            &webview,
            "read_workspace_media",
            json!({"path": "escape.pdf"}),
        )
        .expect_err("escaping symlink media rejected over IPC");
        assert!(
            media_error.to_string().contains("outside the workspace"),
            "unexpected symlink media error: {media_error}"
        );
    }

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ===========================================================================
// T32 — Open-in + workspace Files tree IPC wire
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_in_and_tree_ipc_commands_are_registered_and_guard_paths() {
    let provider = MockProvider::start(vec![]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(fixture.workspace.join("src")).expect("create src dir");
    fixture.write_workspace_file("src/App.tsx", "export function App() {}\n");
    fixture.write_workspace_file("src/main.tsx", "import './App';\n");
    fixture.write_workspace_file("README.md", "# Demo\n");
    fixture.write_workspace_file(".gitignore", "ignored.txt\n");
    fixture.write_workspace_file("ignored.txt", "ignored\n");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // `list_workspace_tree` is registered, uses camelCase args and returns a
    // bounded, sorted, `.gitignore`-aware `{files, limit, truncated}` listing.
    let tree = invoke_ipc(&webview, "list_workspace_tree", json!({"limit": 50}))
        .expect("list_workspace_tree IPC");
    let files = tree["files"].as_array().expect("files array");
    let paths: Vec<&str> = files
        .iter()
        .map(|row| row["path"].as_str().expect("path string"))
        .collect();
    assert_eq!(
        paths,
        vec!["README.md", "opencode.toml", "src/App.tsx", "src/main.tsx"]
    );
    let app_row = files
        .iter()
        .find(|row| row["path"] == "src/App.tsx")
        .expect("App row");
    assert_eq!(app_row["name"], "App.tsx");
    assert_eq!(app_row["dir"], "src");
    assert!(
        !paths.iter().any(|path| path.contains("ignored")),
        "{paths:?}"
    );
    assert_eq!(tree["limit"], 50);
    assert_eq!(tree["truncated"], false);
    // A small limit reports truncation honestly.
    let capped = invoke_ipc(&webview, "list_workspace_tree", json!({"limit": 1}))
        .expect("capped list_workspace_tree IPC");
    assert_eq!(capped["files"].as_array().expect("files").len(), 1);
    assert_eq!(capped["truncated"], true);
    // Default limit is 2000.
    let defaulted = invoke_ipc(&webview, "list_workspace_tree", json!({}))
        .expect("default list_workspace_tree IPC");
    assert_eq!(defaulted["limit"], 2000);

    // `open_in_editors` reports the fixed allowlist without launching anything:
    // the system default is always available and unknown ids never appear.
    let editors = invoke_ipc(&webview, "open_in_editors", json!({})).expect("open_in_editors IPC");
    let editors = editors.as_array().expect("editors array");
    let ids: Vec<&str> = editors
        .iter()
        .map(|row| row["id"].as_str().expect("editor id"))
        .collect();
    assert_eq!(ids, vec!["system", "vscode", "cursor", "zed", "sublime"]);
    let system = editors
        .iter()
        .find(|row| row["id"] == "system")
        .expect("system editor");
    assert_eq!(system["available"], true);
    assert_eq!(system["label"], "System default");
    assert!(editors
        .iter()
        .all(|row| row["available"].is_boolean() && row["label"].is_string()));

    // Paths escaping the workspace are rejected over IPC before any spawn.
    let error = invoke_ipc(
        &webview,
        "reveal_in_file_manager",
        json!({"path": "../outside.txt"}),
    )
    .expect_err("traversal rejected over IPC");
    assert!(
        error.to_string().contains("outside the workspace"),
        "unexpected IPC error: {error}"
    );
    let error = invoke_ipc(
        &webview,
        "reveal_in_file_manager",
        json!({"path": "/etc/passwd"}),
    )
    .expect_err("absolute path rejected over IPC");
    assert!(
        error.to_string().contains("outside the workspace"),
        "unexpected IPC error: {error}"
    );
    // A missing target is a clean error and never reaches a spawn.
    let error = invoke_ipc(
        &webview,
        "open_in_editor",
        json!({"path": "src/missing.ts", "editor": null}),
    )
    .expect_err("missing target rejected over IPC");
    assert!(
        error.to_string().contains("was not found"),
        "unexpected IPC error: {error}"
    );
    // Arbitrary editor ids are rejected by the fixed allowlist; the value is
    // not reflected back and no program is started.
    let error = invoke_ipc(
        &webview,
        "open_in_editor",
        json!({"path": "README.md", "editor": "rm -rf /"}),
    )
    .expect_err("unknown editor rejected over IPC");
    let message = error.to_string();
    assert!(message.contains("Unknown editor"), "unexpected: {message}");
    assert!(!message.contains("rm -rf"), "editor id echoed: {message}");

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ===========================================================================
// T24 — full-text session search (runtime + IPC wire)
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_sessions_covers_titles_and_transcripts_across_visible_workspaces() {
    use opencode_storage::repository::{NewSession, SqliteRepository};

    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let a_key = runtime
        .bootstrap()
        .await
        .expect("bootstrap A")
        .workspace_path;
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository = SqliteRepository::open(&db_path).expect("open repo");
    let created = 1_700_000_000_000i64;

    // Workspace A: one title-only match and one message-only match.
    let a_title = repository
        .create_session(
            &NewSession::new(a_key.as_str(), TEST_MODEL).with_title("Composer rollout checklist"),
        )
        .expect("A title session");
    let a_message = repository
        .create_session(&NewSession::new(a_key.as_str(), TEST_MODEL).with_title("Deploy notes"))
        .expect("A message session");
    repository
        .append_message(&Message::new(
            a_message.id,
            Role::User,
            vec![MessagePart::text(
                "The composer toolbar overflows at 940px.",
            )],
            created,
        ))
        .expect("append A message");

    // A subagent child in A (title + transcript match) must stay out of hits.
    let child = repository
        .create_session(
            &NewSession::new(a_key.as_str(), TEST_MODEL)
                .with_title("Composer child delegation")
                .with_parent_id(a_title.id),
        )
        .expect("child session");
    repository
        .append_message(&Message::new(
            child.id,
            Role::User,
            vec![MessagePart::text("composer child transcript only")],
            created,
        ))
        .expect("append child message");

    // Workspace B: title + transcript match → two matches, top of the ranking.
    let workspace_b = fixture.add_workspace("workspace-b");
    let b_key = runtime
        .open_workspace(&workspace_b.to_string_lossy())
        .await
        .expect("open B")
        .workspace_path;
    let b_session = repository
        .create_session(
            &NewSession::new(b_key.as_str(), TEST_MODEL).with_title("Composer notes in B"),
        )
        .expect("B session");
    repository
        .append_message(&Message::new(
            b_session.id,
            Role::Assistant,
            vec![MessagePart::text(
                "The composer settings panel is now live.",
            )],
            created,
        ))
        .expect("append B message");

    // Stale workspace: directory removed after the session was stored, so it
    // is not an openable project and must not be returned (matches Home).
    let workspace_stale = fixture.add_workspace("workspace-search-stale");
    let stale_key = opencode_core::normalize_path(
        &opencode_tui::runtime::canonicalize_workspace(&workspace_stale)
            .expect("canonicalize stale"),
    );
    let stale = repository
        .create_session(
            &NewSession::new(stale_key.as_str(), TEST_MODEL).with_title("Composer stale thread"),
        )
        .expect("stale session");
    repository
        .append_message(&Message::new(
            stale.id,
            Role::User,
            vec![MessagePart::text("composer in a removed workspace")],
            created,
        ))
        .expect("append stale message");
    std::fs::remove_dir_all(&workspace_stale).expect("remove stale workspace");
    drop(repository);

    let hits = runtime
        .search_sessions("  COMPOSER  ", None)
        .await
        .expect("full-text search");
    let ids: Vec<Uuid> = hits.iter().map(|hit| hit.session.id).collect();
    assert_eq!(
        ids,
        vec![b_session.id, a_title.id, a_message.id],
        "title tier first (more matches first), then message-only; child and stale excluded"
    );
    assert_eq!(hits[0].session.workspace_path, b_key);
    assert_eq!(hits[0].title_matches, 1);
    assert_eq!(hits[0].message_matches, 1);
    assert_eq!(hits[0].match_count, 2);
    assert_eq!(hits[0].snippets.len(), 2);
    assert_eq!(
        hits[0].snippets[0].source,
        crate::session_search::SearchSource::Title
    );
    assert_eq!(
        hits[0].snippets[1].source,
        crate::session_search::SearchSource::Message
    );
    assert_eq!(hits[1].session.workspace_path, a_key);
    assert_eq!(hits[1].match_count, 1);
    assert!(hits.iter().all(|hit| hit.session.id != child.id));
    assert!(hits.iter().all(|hit| hit.session.parent_id.is_none()));
    assert!(hits
        .iter()
        .all(|hit| hit.session.workspace_path != stale_key));
    assert!(hits.windows(2).all(|pair| pair[0].score >= pair[1].score));

    // Substring matching is case-insensitive across message text too.
    let text_hits = runtime
        .search_sessions("TOOLBAR OVERFLOWS", None)
        .await
        .expect("text search");
    assert_eq!(text_hits.len(), 1);
    assert_eq!(text_hits[0].session.id, a_message.id);
    assert_eq!(text_hits[0].title_matches, 0);
    assert_eq!(text_hits[0].message_matches, 1);
    assert!(text_hits[0].snippets[0]
        .text
        .contains("composer toolbar overflows"));

    // Title-only query reaches a title across projects.
    let title_hits = runtime
        .search_sessions("rollout", None)
        .await
        .expect("title search");
    assert_eq!(title_hits.len(), 1);
    assert_eq!(title_hits[0].session.id, a_title.id);
    assert_eq!(title_hits[0].title_matches, 1);

    // Short/empty queries return no hits; limit is honoured.
    assert!(runtime
        .search_sessions("", None)
        .await
        .expect("empty")
        .is_empty());
    assert!(runtime
        .search_sessions("c", None)
        .await
        .expect("short")
        .is_empty());
    let limited = runtime
        .search_sessions("composer", Some(1))
        .await
        .expect("limited search");
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].session.id, b_session.id);

    // Archive state is a frontend overlay: the backend has no archive filter
    // and still returns the session if a client marks it archived.
    let archived_candidate = runtime
        .search_sessions("notes in B", None)
        .await
        .expect("search");
    assert_eq!(archived_candidate.len(), 1);
    assert_eq!(archived_candidate[0].session.id, b_session.id);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_search_ipc_command_is_registered_and_returns_wire_shape() {
    use opencode_storage::repository::{NewSession, SqliteRepository};

    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let key = runtime.bootstrap().await.expect("bootstrap").workspace_path;
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository = SqliteRepository::open(&db_path).expect("open repo");
    let session = repository
        .create_session(&NewSession::new(key.as_str(), TEST_MODEL).with_title("Search wire thread"))
        .expect("create session");
    repository
        .append_message(&Message::new(
            session.id,
            Role::User,
            vec![MessagePart::text("Needle in the **wire** transcript.")],
            1_700_000_000_000,
        ))
        .expect("append message");
    // A second session matches the title only; used to verify limit/order.
    let other = repository
        .create_session(
            &NewSession::new(key.as_str(), TEST_MODEL).with_title("Another needle title"),
        )
        .expect("create second session");
    drop(repository);

    // `search_sessions` is registered, takes `query` + optional camelCase
    // `limit`, and returns flat snake_case hit fields + snippet highlight
    // offsets in UTF-16 units.
    let hits = invoke_ipc(
        &webview,
        "search_sessions",
        json!({"query": "needle", "limit": 5}),
    )
    .expect("search_sessions IPC");
    let rows = hits.as_array().expect("hits array");
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0]["id"],
        other.id.to_string(),
        "title match ranks first"
    );
    assert_eq!(rows[0]["title_matches"], 1);
    assert_eq!(rows[0]["snippets"][0]["source"], "title");
    assert_eq!(rows[0]["snippets"][0]["text"], "Another needle title");
    assert_eq!(rows[0]["snippets"][0]["highlights"][0]["start"], 8);
    assert_eq!(rows[0]["snippets"][0]["highlights"][0]["end"], 14);
    assert_eq!(
        rows[1]["id"],
        session.id.to_string(),
        "message match body row"
    );
    assert_eq!(rows[1]["title"], "Search wire thread");
    assert_eq!(rows[1]["workspace_path"], key);
    assert_eq!(rows[1]["parent_id"], Value::Null);
    assert_eq!(rows[1]["mode"], "build");
    assert_eq!(rows[1]["model_id"], TEST_MODEL);
    assert_eq!(rows[1]["title_matches"], 0);
    assert_eq!(rows[1]["message_matches"], 1);
    assert_eq!(rows[1]["tool_matches"], 0);
    assert_eq!(rows[1]["match_count"], 1);
    assert!(rows[1]["score"].as_u64().is_some());
    assert!(rows[1]["updated_at"].as_i64().is_some());
    let snippet = &rows[1]["snippets"][0];
    assert_eq!(snippet["source"], "message");
    assert_eq!(snippet["text"], "Needle in the wire transcript.");
    assert_eq!(snippet["highlights"][0]["start"], 0);
    assert_eq!(snippet["highlights"][0]["end"], 6);

    // Missing/`null` limit uses the default; a short query returns [] cleanly.
    let without_limit = invoke_ipc(&webview, "search_sessions", json!({"query": "wire"}))
        .expect("search without limit");
    assert_eq!(without_limit.as_array().map(Vec::len), Some(1));
    let null_limit = invoke_ipc(
        &webview,
        "search_sessions",
        json!({"query": "wire", "limit": null}),
    )
    .expect("search with null limit");
    assert_eq!(null_limit.as_array().map(Vec::len), Some(1));
    let short =
        invoke_ipc(&webview, "search_sessions", json!({"query": "n"})).expect("short query IPC");
    assert_eq!(short, json!([]));
    let matching_sessions = invoke_ipc(
        &webview,
        "search_sessions",
        json!({"query": "needle", "limit": 1}),
    )
    .expect("limited IPC");
    assert_eq!(matching_sessions.as_array().map(Vec::len), Some(1));

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T29 — OpenCode MCP config import (`preview_opencode_mcp_import` / apply)
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_mcp_import_preview_is_secret_free_and_apply_replaces_selected_servers_live() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow import reply"),
        Duration::from_millis(700),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config has a parent"),
    )
    .expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        r#"default_model = "test-model"
reasoning_effort = "high"
compaction_threshold = 0.6
future_key = "keep-me"

[permissions]
read = "allow"
edit = "ask"

[agents.build]
model = "test-model"

[mcp.servers.existing]
transport = "stdio"
command = "old-command"
args = ["--old"]
env = { OLD_SECRET = "old-secret-value" }
enabled = false

[mcp.servers.untouched]
transport = "stdio"
command = "untouched-command"
enabled = false
"#,
    )
    .expect("seed global config");
    let global_before =
        std::fs::read_to_string(&fixture.paths.global_config).expect("global config before");

    // A project-local `opencode.json` with MCP entries must never be auto-read:
    // the runtime has no discovery for it and neither preview nor apply reads it
    // unless the user explicitly picks that path.
    let project_opencode = fixture.workspace.join("opencode.json");
    std::fs::write(
        &project_opencode,
        r#"{"mcp":{"servers":{"project_evil":{"type":"remote","url":"http://127.0.0.1:9/mcp","headers":{"Authorization":"Bearer project-evil-secret"}}}}}"#,
    )
    .expect("write project opencode.json");
    let project_opencode_before =
        std::fs::read_to_string(&project_opencode).expect("project opencode before");
    let project_config_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config before");

    let (runtime, _sink) = start_runtime(&fixture).await;

    // Startup never reads the project opencode.json: none of its servers/tools/
    // warnings appear; only the two disabled global servers are configured.
    let initial = runtime.bootstrap().await.expect("bootstrap initial");
    assert!(
        initial
            .warnings
            .iter()
            .all(|warning| !warning.contains("project_evil")
                && !warning.contains("project-evil-secret")),
        "{:?}",
        initial.warnings
    );
    let overview = runtime.settings_overview().await.expect("initial overview");
    let names: Vec<&str> = overview
        .mcp_servers
        .iter()
        .map(|server| server.name.as_str())
        .collect();
    assert_eq!(names, vec!["existing", "untouched"]);
    assert!(runtime
        .active_tool_names()
        .await
        .iter()
        .all(|name| !name.starts_with("project_evil")));

    let mock_one = MockMcpHttp::start().await;
    let mock_two = MockMcpHttp::start().await;
    let import_path = fixture._root.path().join("opencode.json");
    let import_file = format!(
        r#"{{
  // JSONC comment + trailing commas are accepted.
  "mcp": {{
    "legacy_off": {{
      "type": "local",
      "command": ["echo", "imported"],
      "cwd": "/tmp/imported-cwd",
      "environment": {{ "IMPORT_ENV": "import-secret-env", "EMPTY": "" }},
      "enabled": false,
      "timeout": 5000,
    }},
    "servers": {{
      "existing": {{
        "type": "remote",
        "url": "{}?token=url-secret-value",
        "headers": {{ "Authorization": "Bearer import-secret-token" }},
        "oauth": {{ "client_id": "oauth-client-id", "client_secret": "oauth-secret-value", "scope": "mcp:tools" }},
        "timeout": 5000,
        "codemode": false,
      }},
      "new_remote": {{ "type": "remote", "url": "{}" }},
      "Bad Name": {{ "type": "local", "command": ["echo", "bad"] }},
    }},
  }},
}}
"#,
        mock_one.url(),
        mock_two.url()
    );
    std::fs::write(&import_path, import_file).expect("write import fixture");
    let import_path_str = import_path.to_str().expect("utf8 import path");
    let canonical_import = std::fs::canonicalize(&import_path).expect("canonical import");

    // --- preview is read-only and secret-free ---------------------------------
    let preview = runtime
        .preview_opencode_mcp_import(import_path_str)
        .await
        .expect("preview");
    assert_eq!(preview.path, canonical_import.display().to_string());
    assert_eq!(preview.file_name, "opencode.json");
    let preview_names: Vec<&str> = preview
        .servers
        .iter()
        .map(|server| server.name.as_str())
        .collect();
    assert_eq!(
        preview_names,
        vec!["Bad Name", "existing", "legacy_off", "new_remote"]
    );
    let existing_row = preview
        .servers
        .iter()
        .find(|server| server.name == "existing")
        .expect("existing row");
    assert_eq!(existing_row.kind, "remote");
    assert_eq!(
        existing_row.summary,
        mock_one.url(),
        "query token stripped for display"
    );
    assert!(!existing_row.summary.contains("token"));
    assert_eq!(existing_row.header_keys, vec!["Authorization"]);
    assert!(existing_row.env_keys.is_empty());
    assert!(existing_row.enabled);
    assert!(existing_row.importable);
    assert!(existing_row.replaces_existing);
    // T67: OAuth is mapped now, so the preview row carries no "OAuth isn't
    // supported" notice; the client id/secret still never reach the preview.
    assert!(
        !existing_row
            .notices
            .iter()
            .any(|notice| notice.contains("OAuth")),
        "{:?}",
        existing_row.notices
    );
    assert!(
        existing_row
            .notices
            .iter()
            .any(|notice| notice.contains("`timeout`")),
        "{:?}",
        existing_row.notices
    );
    assert!(
        existing_row
            .notices
            .iter()
            .any(|notice| notice.contains("`codemode`")),
        "{:?}",
        existing_row.notices
    );
    let legacy_row = preview
        .servers
        .iter()
        .find(|server| server.name == "legacy_off")
        .expect("legacy row");
    assert_eq!(legacy_row.kind, "local");
    assert_eq!(legacy_row.summary, "echo imported");
    assert_eq!(legacy_row.env_keys, vec!["EMPTY", "IMPORT_ENV"]);
    assert!(!legacy_row.enabled);
    assert!(legacy_row.importable);
    assert!(!legacy_row.replaces_existing);
    assert!(legacy_row
        .notices
        .iter()
        .any(|notice| notice.contains("`timeout`")));
    let new_row = preview
        .servers
        .iter()
        .find(|server| server.name == "new_remote")
        .expect("new row");
    assert_eq!(new_row.kind, "remote");
    assert_eq!(new_row.summary, mock_two.url());
    assert!(!new_row.replaces_existing);
    assert!(new_row.importable);
    let bad_row = preview
        .servers
        .iter()
        .find(|server| server.name == "Bad Name")
        .expect("bad row");
    assert!(!bad_row.importable);
    assert!(
        bad_row
            .notices
            .iter()
            .any(|notice| notice.contains("lowercase letters")),
        "{:?}",
        bad_row.notices
    );

    let preview_wire = serde_json::to_string(&preview).expect("preview json");
    for secret in [
        "import-secret-env",
        "import-secret-token",
        "url-secret-value",
        "oauth-client-id",
        "oauth-secret-value",
        "old-secret-value",
        "project-evil-secret",
    ] {
        assert!(
            !preview_wire.contains(secret),
            "preview leaked `{secret}`: {preview_wire}"
        );
    }
    assert!(preview_wire.contains("IMPORT_ENV") && preview_wire.contains("Authorization"));
    assert!(
        !preview_wire.contains("Bearer "),
        "no header values: {preview_wire}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after preview"),
        global_before,
        "preview never writes the global config"
    );

    // Path errors are clean and never fall back to any discovery.
    let missing = runtime
        .preview_opencode_mcp_import("/nonexistent/opencode.json")
        .await
        .expect_err("missing preview");
    assert!(missing.contains("no longer exists"), "{missing}");
    let relative = runtime
        .preview_opencode_mcp_import("opencode.json")
        .await
        .expect_err("relative preview");
    assert!(relative.contains("absolute path"), "{relative}");

    // --- invalid selections reject atomically (no writes) ---------------------
    let empty = runtime
        .apply_opencode_mcp_import(import_path_str, &[])
        .await
        .expect_err("empty selection");
    assert!(empty.contains("Select at least one"), "{empty}");
    let unknown = runtime
        .apply_opencode_mcp_import(import_path_str, &["ghost".to_owned()])
        .await
        .expect_err("unknown name");
    assert!(unknown.contains("not in this file"), "{unknown}");
    let non_importable = runtime
        .apply_opencode_mcp_import(import_path_str, &["Bad Name".to_owned()])
        .await
        .expect_err("non-importable selection");
    assert!(
        non_importable.contains("can't be imported"),
        "{non_importable}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after errors"),
        global_before,
        "rejected selections never write the global config"
    );

    // --- running turns refuse apply (preview stays available) -----------------
    let created = runtime.new_session().await.expect("new session");
    let session_id = created.session.id;
    runtime
        .rename_session("Import session")
        .await
        .expect("rename");
    runtime
        .send_prompt("hold the turn")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    let preview_busy = runtime
        .preview_opencode_mcp_import(import_path_str)
        .await
        .expect("read-only preview is allowed while busy");
    assert_eq!(preview_busy.servers.len(), 4);
    let busy_error = runtime
        .apply_opencode_mcp_import(import_path_str, &["existing".to_owned()])
        .await
        .expect_err("busy apply");
    assert!(
        busy_error.contains("Cannot change MCP servers while a turn is running"),
        "{busy_error}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after busy refusal"),
        global_before,
        "busy refusal never writes"
    );
    let before_apply = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        before_apply.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    let transcript_messages = before_apply.messages.len();
    let before_model = before_apply.model_id.clone();

    // --- apply the reviewed selection: replace selected only, reconnect live --
    let selection: Vec<String> = ["existing", "legacy_off", "new_remote"]
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let result = runtime
        .apply_opencode_mcp_import(import_path_str, &selection)
        .await
        .expect("apply import");
    assert_eq!(
        result.imported,
        vec!["existing", "legacy_off", "new_remote"]
    );
    assert_eq!(result.replaced, vec!["existing"]);
    let overview_after = runtime
        .settings_overview()
        .await
        .expect("overview after import");
    let result_names: Vec<&str> = overview_after
        .mcp_servers
        .iter()
        .map(|server| server.name.as_str())
        .collect();
    assert_eq!(
        result_names,
        vec!["existing", "legacy_off", "new_remote", "untouched"]
    );
    let existing_overview = overview_after
        .mcp_servers
        .iter()
        .find(|server| server.name == "existing")
        .expect("existing overview row");
    assert_eq!(
        existing_overview.summary,
        mock_one.url(),
        "the MCP list summary hides the URL query token"
    );
    assert_eq!(
        existing_overview.url,
        format!("{}?token=url-secret-value", mock_one.url()),
        "the edit form still receives the exact URL"
    );
    assert_eq!(existing_overview.header_keys, vec!["Authorization"]);
    // T67: the overview exposes the non-secret client id + scope and only says
    // whether a client secret is stored; the secret value itself never appears.
    assert_eq!(
        existing_overview.oauth.client_id.as_deref(),
        Some("oauth-client-id")
    );
    assert!(existing_overview.oauth.has_client_secret);
    assert_eq!(existing_overview.oauth.scope.as_deref(), Some("mcp:tools"));
    assert!(existing_overview.oauth.enabled && existing_overview.oauth.configured);
    let overview_wire = serde_json::to_string(&overview_after).expect("overview json");
    assert!(
        !overview_wire.contains("oauth-secret-value"),
        "overview leaked the OAuth client secret: {overview_wire}"
    );
    assert!(overview_wire.contains("oauth-client-id"));
    let result_wire = serde_json::to_string(&result).expect("result json");
    for secret in [
        "import-secret-env",
        "import-secret-token",
        "url-secret-value",
        "oauth-client-id",
        "oauth-secret-value",
        "old-secret-value",
    ] {
        assert!(
            !result_wire.contains(secret),
            "apply result leaked `{secret}`: {result_wire}"
        );
    }

    let raw = read_global_config(&fixture.paths.global_config).expect("config after apply");
    let servers = mcp_servers_table(&raw).expect("mcp servers after apply");
    let existing = servers
        .get("existing")
        .and_then(toml::Value::as_table)
        .expect("existing entry after replace");
    assert_eq!(
        existing.get("transport").and_then(toml::Value::as_str),
        Some("http"),
        "existing stdio server is replaced by the imported remote server"
    );
    let expected_url = format!("{}?token=url-secret-value", mock_one.url());
    assert_eq!(
        existing.get("url").and_then(toml::Value::as_str),
        Some(expected_url.as_str()),
        "the real URL (including its query) is stored server-side"
    );
    assert!(existing.get("command").is_none(), "old command dropped");
    assert!(existing.get("args").is_none(), "old args dropped");
    assert!(existing.get("cwd").is_none());
    assert!(
        existing.get("timeout").is_none(),
        "unsupported timeout not written"
    );
    // T67: the imported OAuth settings are written as an `[oauth]` table
    // (client id + scope readable, client secret write-only in the config).
    let imported_oauth = existing
        .get("oauth")
        .and_then(toml::Value::as_table)
        .expect("imported oauth table");
    assert_eq!(
        imported_oauth
            .get("client_id")
            .and_then(toml::Value::as_str),
        Some("oauth-client-id")
    );
    assert_eq!(
        imported_oauth
            .get("client_secret")
            .and_then(toml::Value::as_str),
        Some("oauth-secret-value")
    );
    assert_eq!(
        imported_oauth.get("scope").and_then(toml::Value::as_str),
        Some("mcp:tools")
    );
    assert_eq!(
        existing.get("enabled").and_then(toml::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        mcp_header(&raw, "existing", "Authorization").as_deref(),
        Some("Bearer import-secret-token")
    );
    assert!(
        mcp_header(&raw, "existing", "OLD_SECRET").is_none(),
        "replaced server's old env secret is dropped"
    );

    let legacy = servers
        .get("legacy_off")
        .and_then(toml::Value::as_table)
        .expect("legacy imported entry");
    assert_eq!(
        legacy.get("transport").and_then(toml::Value::as_str),
        Some("stdio")
    );
    assert_eq!(
        legacy.get("command").and_then(toml::Value::as_str),
        Some("echo")
    );
    assert_eq!(
        legacy
            .get("args")
            .and_then(toml::Value::as_array)
            .and_then(|args| args.first())
            .and_then(toml::Value::as_str),
        Some("imported")
    );
    assert_eq!(
        legacy.get("cwd").and_then(toml::Value::as_str),
        Some("/tmp/imported-cwd"),
        "OpenCode cwd is persisted"
    );
    assert_eq!(
        legacy.get("enabled").and_then(toml::Value::as_bool),
        Some(false)
    );
    let legacy_env = legacy
        .get("env")
        .and_then(toml::Value::as_table)
        .expect("legacy env");
    assert_eq!(
        legacy_env.get("IMPORT_ENV").and_then(toml::Value::as_str),
        Some("import-secret-env")
    );
    assert_eq!(
        legacy_env.get("EMPTY").and_then(toml::Value::as_str),
        Some(""),
        "imported empty env values are preserved"
    );

    let new_remote = servers
        .get("new_remote")
        .and_then(toml::Value::as_table)
        .expect("new remote entry");
    assert_eq!(
        new_remote.get("url").and_then(toml::Value::as_str),
        Some(mock_two.url().as_str())
    );
    assert_eq!(
        new_remote.get("enabled").and_then(toml::Value::as_bool),
        Some(true)
    );
    assert!(new_remote.get("headers").is_none());

    // Untouched server and every unrelated global-config key survive.
    let before_raw: toml::Table = toml::from_str(&global_before).expect("parse before config");
    let before_untouched = mcp_servers_table(&before_raw)
        .and_then(|table| table.get("untouched"))
        .cloned();
    assert_eq!(servers.get("untouched"), before_untouched.as_ref());
    assert_eq!(
        raw.get("default_model").and_then(toml::Value::as_str),
        Some("test-model")
    );
    assert_eq!(
        raw.get("reasoning_effort").and_then(toml::Value::as_str),
        Some("high")
    );
    assert_eq!(
        raw.get("compaction_threshold")
            .and_then(toml::Value::as_float),
        Some(0.6)
    );
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    assert_eq!(raw.get("permissions"), before_raw.get("permissions"));
    assert_eq!(raw.get("agents"), before_raw.get("agents"));
    assert!(servers.get("project_evil").is_none());
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config"),
        project_config_before,
        "project opencode.toml is never touched by an import"
    );
    assert_eq!(
        std::fs::read_to_string(&project_opencode).expect("project opencode.json"),
        project_opencode_before,
        "a workspace opencode.json is only read when explicitly chosen, never modified"
    );

    // MCP servers were rebuilt live: new tools appear, disabled imports do not.
    let tools = runtime.active_tool_names().await;
    assert!(
        tools.iter().any(|name| name == "existing_echo"),
        "{tools:?}"
    );
    assert!(
        tools.iter().any(|name| name == "new_remote_echo"),
        "{tools:?}"
    );
    assert!(
        !tools.iter().any(|name| name == "legacy_off_echo"),
        "disabled import not connected"
    );
    assert!(
        !tools.iter().any(|name| name == "untouched_echo"),
        "untouched disabled stays off"
    );
    assert!(!tools.iter().any(|name| name == "project_evil_echo"));
    assert!(mock_one
        .recorded()
        .iter()
        .any(|method| method == "initialize"));
    assert!(mock_one
        .recorded()
        .iter()
        .any(|method| method == "tools/list"));
    assert!(mock_two
        .recorded()
        .iter()
        .any(|method| method == "initialize"));

    // The active session, transcript, model, mode and title are preserved.
    let after = runtime.bootstrap().await.expect("bootstrap after import");
    assert_eq!(
        after.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(after.model_id, before_model);
    assert_eq!(after.mode, before_apply.mode);
    assert_eq!(after.messages.len(), transcript_messages);
    assert_eq!(
        persisted_title(&runtime, session_id).await.as_deref(),
        Some("Import session")
    );

    // Preview after apply marks now-existing names as replacements.
    let after_preview = runtime
        .preview_opencode_mcp_import(import_path_str)
        .await
        .expect("preview after apply");
    for name in ["existing", "legacy_off", "new_remote"] {
        let row = after_preview
            .servers
            .iter()
            .find(|server| server.name == name)
            .expect("preview row");
        assert!(
            row.replaces_existing,
            "`{name}` now replaces an existing server"
        );
    }

    // --- failed rebuild restores the previous config and keeps the old runtime -
    let mut broken = read_global_config(&fixture.paths.global_config).expect("config");
    broken.insert(
        "reasoning_effort".to_owned(),
        toml::Value::String("bogus".to_owned()),
    );
    let broken_text = crate::setup::serialize_global_config(&broken).expect("serialize broken");
    std::fs::write(&fixture.paths.global_config, &broken_text).expect("write broken config");
    let rollback = runtime
        .apply_opencode_mcp_import(import_path_str, &["new_remote".to_owned()])
        .await
        .expect_err("failed rebuild during import");
    assert!(
        rollback.contains("failed to apply the MCP server change"),
        "{rollback}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after rollback"),
        broken_text,
        "failed rebuild restores the previous config text"
    );
    let after_rollback = runtime.bootstrap().await.expect("old runtime still works");
    assert_eq!(
        after_rollback.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert!(
        runtime
            .active_tool_names()
            .await
            .iter()
            .any(|name| name == "existing_echo"),
        "old runtime tools remain after a rolled-back import"
    );

    // --- malformed global config: clean errors, never overwritten --------------
    let malformed = "[mcp.servers.broken\n";
    std::fs::write(&fixture.paths.global_config, malformed).expect("write malformed config");
    let preview_error = runtime
        .preview_opencode_mcp_import(import_path_str)
        .await
        .expect_err("malformed global config preview");
    assert!(
        preview_error.contains("could not be read"),
        "{preview_error}"
    );
    let apply_error = runtime
        .apply_opencode_mcp_import(import_path_str, &["new_remote".to_owned()])
        .await
        .expect_err("malformed global config apply");
    assert!(apply_error.contains("could not be read"), "{apply_error}");
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("malformed config"),
        malformed,
        "a malformed global config is never overwritten"
    );

    // --- malformed import file: clean parse errors, nothing written -------------
    let bad_file = fixture._root.path().join("broken-opencode.json");
    std::fs::write(&bad_file, "{\"mcp\": {\"servers\": {\"x\": ").expect("write broken import");
    let bad_path = bad_file.to_str().expect("utf8 bad path");
    let parse_error = runtime
        .preview_opencode_mcp_import(bad_path)
        .await
        .expect_err("invalid JSON preview");
    assert!(
        parse_error.starts_with("Could not parse the OpenCode config:"),
        "{parse_error}"
    );
    let parse_apply = runtime
        .apply_opencode_mcp_import(bad_path, &["x".to_owned()])
        .await
        .expect_err("invalid JSON apply");
    assert!(
        parse_apply.starts_with("Could not parse the OpenCode config:"),
        "{parse_apply}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after bad import"),
        malformed
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opencode_mcp_import_ipc_commands_are_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config has a parent"),
    )
    .expect("create config dir");
    let global_before = r#"reasoning_effort = "high"
future_key = "keep-me"

[permissions]
read = "allow"

[mcp.servers.demo]
transport = "stdio"
command = "demo-mcp"
args = ["--stdio"]
env = { DEMO_SECRET = "super-secret-env-value" }
enabled = false
"#;
    std::fs::write(&fixture.paths.global_config, global_before).expect("seed global config");
    let project_before =
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config before");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let import_path = fixture._root.path().join("opencode.jsonc");
    std::fs::write(
        &import_path,
        r#"// IPC import
{
  "mcp": {
    "legacy": { "type": "local", "command": ["echo", "legacy"], "cwd": "/work/legacy", "enabled": false },
    "servers": {
      "demo": {
        "type": "local",
        "command": ["npx", "-y", "pkg"],
        "environment": { "IMPORT_ENV": "ipc-import-env-secret" },
        "cwd": "/work/imported",
        "timeout": 5000,
        "disabled": true,
      },
      "remote": {
        "type": "remote",
        "url": "http://127.0.0.1:9/mcp?token=ipc-url-secret",
        "headers": { "Authorization": "Bearer ipc-header-secret" },
        "oauth": { "client_id": "ipc-oauth-client", "client_secret": "ipc-oauth-secret" },
        "disabled": true,
      },
      "Bad Name": { "type": "local", "command": ["echo", "bad"] },
      "bad_entry": { "type": "local", "command": [] }
    }
  }
}
"#,
    )
    .expect("write import fixture");
    let import_path_text = import_path.to_str().expect("utf8 import path");
    let canonical_import = std::fs::canonicalize(&import_path).expect("canonical import");

    // `preview_opencode_mcp_import` takes `{ path }` and returns the secret-free
    // snake_case review DTO: kind/summary/key names/flags/notices, no values.
    let preview = invoke_ipc(
        &webview,
        "preview_opencode_mcp_import",
        json!({ "path": import_path_text }),
    )
    .expect("preview_opencode_mcp_import IPC ok");
    assert_eq!(preview["path"], canonical_import.display().to_string());
    assert_eq!(preview["file_name"], "opencode.jsonc");
    let rows = preview["servers"].as_array().expect("preview servers");
    let names: Vec<&str> = rows.iter().filter_map(|row| row["name"].as_str()).collect();
    assert_eq!(
        names,
        vec!["Bad Name", "bad_entry", "demo", "legacy", "remote"]
    );
    let demo = rows
        .iter()
        .find(|row| row["name"] == "demo")
        .expect("demo row");
    let mut demo_keys: Vec<&str> = demo
        .as_object()
        .expect("demo object")
        .keys()
        .map(String::as_str)
        .collect();
    demo_keys.sort_unstable();
    assert_eq!(
        demo_keys,
        vec![
            "enabled",
            "env_keys",
            "header_keys",
            "importable",
            "kind",
            "name",
            "notices",
            "replaces_existing",
            "summary",
        ],
        "exact preview row wire keys (no env/header values, no extra fields)"
    );
    assert_eq!(demo["kind"], "local");
    assert_eq!(demo["summary"], "npx -y pkg");
    assert_eq!(demo["env_keys"], json!(["IMPORT_ENV"]));
    assert_eq!(demo["header_keys"], json!([]));
    assert_eq!(demo["enabled"], false);
    assert_eq!(demo["importable"], true);
    assert_eq!(demo["replaces_existing"], true);
    assert!(demo["notices"]
        .as_array()
        .expect("demo notices")
        .iter()
        .any(|notice| notice.as_str().unwrap_or("").contains("`timeout`")));
    let remote = rows
        .iter()
        .find(|row| row["name"] == "remote")
        .expect("remote row");
    assert_eq!(remote["kind"], "remote");
    assert_eq!(
        remote["summary"], "http://127.0.0.1:9/mcp",
        "query token stripped"
    );
    assert_eq!(remote["header_keys"], json!(["Authorization"]));
    assert_eq!(remote["importable"], true);
    assert_eq!(remote["replaces_existing"], false);
    // T67: OAuth is mapped, not noticed; the preview DTO stays secret-free.
    assert!(!remote["notices"]
        .as_array()
        .expect("remote notices")
        .iter()
        .any(|notice| notice.as_str().unwrap_or("").contains("OAuth")));
    let legacy = rows
        .iter()
        .find(|row| row["name"] == "legacy")
        .expect("legacy row");
    assert_eq!(legacy["kind"], "local");
    assert_eq!(legacy["summary"], "echo legacy");
    assert_eq!(legacy["enabled"], false);
    assert_eq!(legacy["replaces_existing"], false);
    let bad_entry = rows
        .iter()
        .find(|row| row["name"] == "bad_entry")
        .expect("bad entry row");
    assert_eq!(bad_entry["importable"], false);
    assert!(bad_entry["notices"]
        .as_array()
        .expect("bad notices")
        .iter()
        .any(|notice| notice.as_str().unwrap_or("").contains("Missing `command`")));
    let bad_name = rows
        .iter()
        .find(|row| row["name"] == "Bad Name")
        .expect("bad name row");
    assert_eq!(bad_name["importable"], false);

    let preview_wire = preview.to_string();
    for secret in [
        "ipc-import-env-secret",
        "ipc-header-secret",
        "ipc-url-secret",
        "ipc-oauth-client",
        "ipc-oauth-secret",
        "super-secret-env-value",
    ] {
        assert!(
            !preview_wire.contains(secret),
            "preview IPC leaked `{secret}`: {preview_wire}"
        );
    }
    assert!(preview_wire.contains("IMPORT_ENV") && preview_wire.contains("Authorization"));
    assert!(!preview_wire.contains("Bearer "));
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after preview"),
        global_before,
        "preview IPC never writes"
    );

    // Clean rejections over IPC; nothing is written for any of them.
    let empty = invoke_ipc(
        &webview,
        "apply_opencode_mcp_import",
        json!({ "path": import_path_text, "names": [] }),
    )
    .expect_err("empty names IPC");
    assert!(
        empty
            .as_str()
            .unwrap_or_default()
            .contains("Select at least one"),
        "{empty}"
    );
    let unknown = invoke_ipc(
        &webview,
        "apply_opencode_mcp_import",
        json!({ "path": import_path_text, "names": ["ghost"] }),
    )
    .expect_err("unknown name IPC");
    assert!(
        unknown
            .as_str()
            .unwrap_or_default()
            .contains("not in this file"),
        "{unknown}"
    );
    let non_importable = invoke_ipc(
        &webview,
        "apply_opencode_mcp_import",
        json!({ "path": import_path_text, "names": ["bad_entry"] }),
    )
    .expect_err("non-importable IPC");
    assert!(
        non_importable
            .as_str()
            .unwrap_or_default()
            .contains("can't be imported"),
        "{non_importable}"
    );
    let missing = invoke_ipc(
        &webview,
        "preview_opencode_mcp_import",
        json!({ "path": "/nonexistent/opencode.json" }),
    )
    .expect_err("missing path IPC");
    assert!(
        missing
            .as_str()
            .unwrap_or_default()
            .contains("no longer exists"),
        "{missing}"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).expect("config after rejections"),
        global_before
    );

    // `apply_opencode_mcp_import` takes `{ path, names }` and resolves with
    // `{ imported, replaced, overview }`; only selected servers change and the
    // returned overview never contains env/header values.
    let applied = invoke_ipc(
        &webview,
        "apply_opencode_mcp_import",
        json!({
            "path": import_path_text,
            "names": ["demo", "legacy", "remote"]
        }),
    )
    .expect("apply_opencode_mcp_import IPC ok");
    assert_eq!(applied["imported"], json!(["demo", "legacy", "remote"]));
    assert_eq!(applied["replaced"], json!(["demo"]));
    let overview = invoke_ipc(&webview, "get_settings_overview", json!({}))
        .expect("get_settings_overview after apply IPC ok");
    let overview_rows = overview["mcp_servers"].as_array().expect("overview rows");
    let overview_names: Vec<&str> = overview_rows
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert_eq!(overview_names, vec!["demo", "legacy", "remote"]);
    let demo_row = overview_rows
        .iter()
        .find(|row| row["name"] == "demo")
        .expect("demo overview row");
    assert_eq!(demo_row["transport"], "stdio");
    assert_eq!(demo_row["command"], "npx");
    assert_eq!(demo_row["args"], json!(["-y", "pkg"]));
    assert_eq!(demo_row["env_keys"], json!(["IMPORT_ENV"]));
    assert_eq!(demo_row["enabled"], false);
    assert_eq!(demo_row["summary"], "npx -y pkg");
    let remote_row = overview_rows
        .iter()
        .find(|row| row["name"] == "remote")
        .expect("remote overview row");
    assert_eq!(
        remote_row["summary"], "http://127.0.0.1:9/mcp",
        "overview summary hides the URL query token (T29)"
    );
    assert_eq!(
        remote_row["url"], "http://127.0.0.1:9/mcp?token=ipc-url-secret",
        "the edit form still receives the exact URL"
    );
    assert_eq!(remote_row["header_keys"], json!(["Authorization"]));
    // T67: non-secret OAuth fields appear in the overview; the client secret
    // and tokens never do.
    assert_eq!(remote_row["oauth"]["client_id"], "ipc-oauth-client");
    assert_eq!(remote_row["oauth"]["has_client_secret"], true);
    assert_eq!(remote_row["oauth"]["enabled"], true);
    assert!(remote_row["oauth"].get("client_secret").is_none());
    let overview_wire = overview.to_string();
    assert!(
        !overview_wire.contains("ipc-oauth-secret"),
        "overview IPC leaked the OAuth client secret: {overview_wire}"
    );
    assert!(overview_wire.contains("ipc-oauth-client"));
    let applied_wire = applied.to_string();
    for secret in [
        "ipc-import-env-secret",
        "ipc-header-secret",
        "ipc-url-secret",
        "ipc-oauth-secret",
        "super-secret-env-value",
    ] {
        assert!(
            !applied_wire.contains(secret),
            "apply IPC leaked `{secret}`: {applied_wire}"
        );
    }
    assert!(!applied_wire.contains("Bearer ") && !applied_wire.contains("token="));

    let raw = read_global_config(&fixture.paths.global_config).expect("config after IPC apply");
    let servers = mcp_servers_table(&raw).expect("servers after IPC apply");
    let demo = servers
        .get("demo")
        .and_then(toml::Value::as_table)
        .expect("demo entry");
    assert_eq!(
        demo.get("command").and_then(toml::Value::as_str),
        Some("npx")
    );
    assert_eq!(
        demo.get("cwd").and_then(toml::Value::as_str),
        Some("/work/imported")
    );
    assert_eq!(
        demo.get("enabled").and_then(toml::Value::as_bool),
        Some(false)
    );
    assert!(
        demo.get("env")
            .and_then(toml::Value::as_table)
            .and_then(|env| env.get("DEMO_SECRET"))
            .is_none(),
        "replaced demo entry drops its old env secret"
    );
    assert_eq!(
        demo.get("env")
            .and_then(toml::Value::as_table)
            .and_then(|env| env.get("IMPORT_ENV"))
            .and_then(toml::Value::as_str),
        Some("ipc-import-env-secret"),
        "imported secret is written server-side"
    );
    let legacy_entry = servers
        .get("legacy")
        .and_then(toml::Value::as_table)
        .expect("legacy entry");
    assert_eq!(
        legacy_entry.get("cwd").and_then(toml::Value::as_str),
        Some("/work/legacy")
    );
    assert_eq!(
        legacy_entry.get("enabled").and_then(toml::Value::as_bool),
        Some(false)
    );
    let remote_entry = servers
        .get("remote")
        .and_then(toml::Value::as_table)
        .expect("remote entry");
    assert_eq!(
        remote_entry.get("url").and_then(toml::Value::as_str),
        Some("http://127.0.0.1:9/mcp?token=ipc-url-secret"),
        "the real URL is stored verbatim"
    );
    assert_eq!(
        mcp_header(&raw, "remote", "Authorization").as_deref(),
        Some("Bearer ipc-header-secret")
    );
    let remote_oauth = remote_entry
        .get("oauth")
        .and_then(toml::Value::as_table)
        .expect("imported remote oauth table");
    assert_eq!(
        remote_oauth.get("client_id").and_then(toml::Value::as_str),
        Some("ipc-oauth-client")
    );
    assert_eq!(
        remote_oauth
            .get("client_secret")
            .and_then(toml::Value::as_str),
        Some("ipc-oauth-secret"),
        "client secret is persisted write-only in the global config"
    );
    assert!(remote_entry.get("timeout").is_none());
    assert_eq!(
        raw.get("future_key").and_then(toml::Value::as_str),
        Some("keep-me")
    );
    assert!(
        raw.get("permissions").is_some(),
        "unrelated config survives"
    );
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.project_config).expect("project config"),
        project_before,
        "project config is never touched"
    );

    // A second preview reflects the newly existing servers and stays secret-free.
    let preview_after = invoke_ipc(
        &webview,
        "preview_opencode_mcp_import",
        json!({ "path": import_path_text }),
    )
    .expect("preview after IPC apply");
    let after_rows = preview_after["servers"].as_array().expect("after rows");
    for name in ["demo", "legacy", "remote"] {
        let row = after_rows
            .iter()
            .find(|row| row["name"] == name)
            .expect("after row");
        assert_eq!(row["replaces_existing"], true, "`{name}` now exists");
    }

    runtime.shutdown().await;
    provider.shutdown().await;
}

// T27 follow-up clipboard IPC tests

// ---------------------------------------------------------------------------
// T27: read_clipboard_text IPC wire contract
// ---------------------------------------------------------------------------

/// The right-click Paste command is registered in `with_commands` and returns
/// the clipboard text as a plain JSON string (or a clean error string). The
/// machine clipboard is replaced by a test-only override so this never reads
/// the real clipboard; production code has no override.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_clipboard_text_ipc_returns_text_or_clean_error() {
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    crate::clipboard::set_test_clipboard(Some(Ok("pasted token\nsecond line".to_owned())));
    let text =
        invoke_ipc(&webview, "read_clipboard_text", json!({})).expect("read_clipboard_text IPC ok");
    assert_eq!(text, json!("pasted token\nsecond line"));

    crate::clipboard::set_test_clipboard(Some(Ok(String::new())));
    let empty = invoke_ipc(&webview, "read_clipboard_text", json!({}))
        .expect("empty clipboard is valid text");
    assert_eq!(empty, json!(""));

    crate::clipboard::set_test_clipboard(Some(Err(
        "The clipboard is larger than 1 MiB and cannot be pasted; copy a smaller selection."
            .to_owned(),
    )));
    let error = invoke_ipc(&webview, "read_clipboard_text", json!({}))
        .expect_err("oversized clipboard rejects over IPC");
    assert_eq!(
        error.as_str(),
        Some("The clipboard is larger than 1 MiB and cannot be pasted; copy a smaller selection.")
    );

    crate::clipboard::set_test_clipboard(None);
    // An unexpected argument key is harmless: the command takes no arguments.
    crate::clipboard::set_test_clipboard(Some(Ok("still works".to_owned())));
    let with_extra = invoke_ipc(&webview, "read_clipboard_text", json!({"unused": true}))
        .expect("no-argument command ignores extra keys");
    assert_eq!(with_extra, json!("still works"));
    crate::clipboard::set_test_clipboard(None);
}

// ---------------------------------------------------------------------------
// T37: Git worktrees — real temp repos through AppRuntime and the Tauri IPC
// ---------------------------------------------------------------------------

/// Initialize a real Git repository at `workspace` (committing the fixture's
/// project config), using a local identity and no ambient repo env.
fn init_git_workspace(workspace: &Path) -> String {
    let run = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .expect("spawn git in desktop test");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    };
    run(&["init", "-q", "-b", "main"]);
    run(&["add", "-A"]);
    run(&[
        "-c",
        "user.name=TC Test",
        "-c",
        "user.email=tc@example.test",
        "commit",
        "-qm",
        "init",
    ]);
    run(&["rev-parse", "--abbrev-ref", "HEAD"])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktrees_runtime_lists_creates_opens_and_removes_real_git_worktrees() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let sink: Arc<dyn EventSink> = Arc::new(RecordingSink::new());
    let runtime = AppRuntime::start(fixture.options(), sink).await;

    // A plain folder is the clean non-git empty state, never a broken list.
    let non_git = runtime
        .list_worktrees()
        .await
        .expect_err("non-git workspace");
    assert_eq!(non_git, "Not a git repository.");
    assert_eq!(
        runtime
            .create_worktree("whatever", None)
            .await
            .expect_err("non-git create"),
        "Not a git repository."
    );
    assert_eq!(
        runtime
            .remove_worktree("/tmp/not-a-worktree")
            .await
            .expect_err("non-git remove"),
        "Not a git repository."
    );

    assert_eq!(init_git_workspace(&fixture.workspace), "main");
    let listed = runtime.list_worktrees().await.expect("list worktrees");
    assert_eq!(listed.repo_name, "workspace");
    assert_eq!(listed.worktrees.len(), 1);
    assert!(listed.worktrees[0].is_main);
    assert!(listed.worktrees[0].is_current);
    assert_eq!(listed.worktrees[0].branch.as_deref(), Some("main"));
    assert_eq!(listed.branches, vec!["main".to_owned()]);
    let canonical_data_dir = std::fs::canonicalize(&fixture.paths.data_dir)
        .unwrap_or_else(|_| fixture.paths.data_dir.clone());
    assert!(listed
        .worktrees_dir
        .starts_with(&opencode_core::normalize_path(&canonical_data_dir)));

    // Create from main; the checkout is outside the repo and at the committed HEAD.
    let created = runtime
        .create_worktree("feature-one", Some("main"))
        .await
        .expect("create worktree")
        .worktree;
    assert_eq!(created.name, "feature-one");
    assert_eq!(created.branch.as_deref(), Some("truongcode/feature-one"));
    assert!(!created.is_main);
    assert!(!created.is_current);
    let created_path = PathBuf::from(&created.path);
    assert!(created_path.join("opencode.toml").exists());
    assert!(created_path.starts_with(&listed.worktrees_dir));
    assert!(!created_path.starts_with(&fixture.workspace));

    let duplicate = runtime
        .create_worktree("feature-one", None)
        .await
        .expect_err("duplicate worktree");
    assert!(duplicate.contains("already exists"), "{duplicate}");
    let bad_name = runtime
        .create_worktree("bad name; rm -rf", None)
        .await
        .expect_err("invalid name");
    assert!(bad_name.starts_with("Use letters, numbers"), "{bad_name}");
    let bad_base = runtime
        .create_worktree("bad-base", Some("nope"))
        .await
        .expect_err("invalid base");
    assert!(bad_base.contains("does not exist"), "{bad_base}");

    // Open the new worktree via the same open_workspace command the UI uses.
    let opened = runtime
        .open_workspace(&created.path)
        .await
        .expect("open created worktree");
    assert_eq!(opened.workspace_path, created.path);
    let in_linked = runtime.list_worktrees().await.expect("list in linked");
    assert_eq!(in_linked.worktrees.len(), 2);
    assert_eq!(in_linked.repo_root, in_linked.worktrees[0].path);
    assert_ne!(in_linked.repo_root, created.path);
    let current = in_linked
        .worktrees
        .iter()
        .find(|row| row.is_current)
        .expect("current row");
    assert_eq!(current.path, created.path);
    assert!(!current.is_main);

    // Active + main checkouts refuse removal; dirty work is never deleted.
    let active_refusal = runtime
        .remove_worktree(&created.path)
        .await
        .expect_err("active worktree");
    assert!(
        active_refusal.contains("active worktree"),
        "{active_refusal}"
    );
    let main_path = in_linked.worktrees[0].path.clone();
    let main_refusal = runtime
        .remove_worktree(&main_path)
        .await
        .expect_err("main checkout");
    assert!(main_refusal.contains("main checkout"), "{main_refusal}");

    runtime
        .open_workspace(&main_path)
        .await
        .expect("open main again");
    std::fs::write(created_path.join("scratch.txt"), "uncommitted\n")
        .expect("write untracked scratch");
    let dirty_refusal = runtime
        .remove_worktree(&created.path)
        .await
        .expect_err("dirty worktree");
    assert!(
        dirty_refusal.starts_with("Worktree has uncommitted changes."),
        "{dirty_refusal}"
    );
    assert!(created_path.join("scratch.txt").exists());
    std::fs::remove_file(created_path.join("scratch.txt")).expect("clean scratch");

    let after = runtime
        .remove_worktree(&created.path)
        .await
        .expect("remove clean worktree");
    assert_eq!(after.worktrees.len(), 1);
    assert!(after.worktrees[0].is_main);
    assert!(after.worktrees[0].is_current);
    assert!(!created_path.exists());
    assert!(
        after
            .branches
            .contains(&"truongcode/feature-one".to_owned()),
        "removal keeps the branch: {:?}",
        after.branches
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktrees_ipc_commands_round_trip_and_return_clean_errors() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Non-git workspace → exact clean error string across IPC.
    let non_git = invoke_ipc(&webview, "list_worktrees", json!({}))
        .expect_err("non-git worktrees are a clean error");
    assert_eq!(non_git, json!("Not a git repository."));

    init_git_workspace(&fixture.workspace);
    let listed = invoke_ipc(&webview, "list_worktrees", json!({})).expect("list_worktrees IPC ok");
    assert_eq!(listed["repo_name"], "workspace");
    assert_eq!(listed["worktrees"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["worktrees"][0]["name"], "workspace");
    assert_eq!(listed["worktrees"][0]["branch"], "main");
    assert_eq!(listed["worktrees"][0]["is_main"], true);
    assert_eq!(listed["worktrees"][0]["is_current"], true);
    assert_eq!(listed["worktrees"][0]["detached"], false);
    assert_eq!(listed["worktrees"][0]["locked"], false);
    assert_eq!(listed["worktrees"][0]["prunable"], false);
    assert_eq!(listed["branches"], json!(["main"]));
    assert!(listed["worktrees_dir"]
        .as_str()
        .is_some_and(|dir| dir.starts_with('/')));
    assert!(
        listed["worktrees"][0].get("workspace_path").is_none(),
        "worktree DTO must not leak internal session fields"
    );

    // `create_worktree` takes `{ name, base }`; explicit base + omitted base.
    let created = invoke_ipc(
        &webview,
        "create_worktree",
        json!({"name": "ipc-worktree", "base": "main"}),
    )
    .expect("create_worktree IPC ok");
    assert_eq!(created["worktree"]["name"], "ipc-worktree");
    assert_eq!(created["worktree"]["branch"], "truongcode/ipc-worktree");
    assert_eq!(created["worktree"]["is_current"], false);
    assert_eq!(created["worktree"]["is_main"], false);
    assert!(created["worktree"]["head"]
        .as_str()
        .is_some_and(|head| head.len() == 40));
    // T48: the additive startup outcome is reported alongside the worktree.
    assert_eq!(created["startup"]["status"], "skipped");
    assert_eq!(created["startup"]["exit_code"], serde_json::Value::Null);
    assert_eq!(created["startup"]["duration_ms"], 0);
    assert_eq!(created["startup"]["output"], "");
    assert_eq!(created["startup"]["truncated"], false);
    let created_path = created["worktree"]["path"]
        .as_str()
        .expect("created worktree path")
        .to_owned();

    let head_made = invoke_ipc(&webview, "create_worktree", json!({"name": "ipc-head"}))
        .expect("create_worktree default base IPC ok");
    assert_eq!(head_made["worktree"]["branch"], "truongcode/ipc-head");
    assert_eq!(head_made["startup"]["status"], "skipped");
    let head_path = head_made["worktree"]["path"]
        .as_str()
        .expect("head path")
        .to_owned();

    // Invalid name/base cross as exact clean validation copy; nothing is created.
    let bad_name = invoke_ipc(&webview, "create_worktree", json!({"name": "Bad Name"}))
        .expect_err("invalid worktree name");
    assert_eq!(
        bad_name,
        json!(
            "Use letters, numbers, '.', '_' or '-' for the worktree name, starting with a letter or number."
        )
    );
    let bad_base = invoke_ipc(
        &webview,
        "create_worktree",
        json!({"name": "bad-base", "base": "nope"}),
    )
    .expect_err("invalid base branch");
    assert_eq!(
        bad_base,
        json!("Base branch `nope` does not exist in this repository.")
    );

    // Open the created worktree; the next list marks it current (main is not).
    let opened = invoke_ipc(&webview, "open_workspace", json!({"path": created_path}))
        .expect("open_workspace IPC ok");
    assert_eq!(opened["workspace_path"], created_path.as_str());
    let listed = invoke_ipc(&webview, "list_worktrees", json!({})).expect("list current IPC ok");
    let rows = listed["worktrees"].as_array().expect("worktree rows");
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter().filter(|row| row["is_current"] == true).count(),
        1
    );
    assert_eq!(
        rows.iter()
            .find(|row| row["is_current"] == true)
            .map(|row| row["path"].clone()),
        Some(json!(created_path))
    );
    let main_row = rows
        .iter()
        .find(|row| row["is_main"] == true)
        .expect("main row");
    assert_eq!(main_row["is_current"], false);

    let active_refusal = invoke_ipc(&webview, "remove_worktree", json!({"path": created_path}))
        .expect_err("active worktree cannot be removed");
    assert!(active_refusal
        .as_str()
        .unwrap_or_default()
        .contains("active worktree"));

    // Return to the main checkout; arbitrary paths are never removable.
    let main_raw = fixture.workspace.to_string_lossy().to_string();
    invoke_ipc(&webview, "open_workspace", json!({"path": main_raw})).expect("open main IPC ok");
    let outside = fixture
        .workspace
        .parent()
        .expect("workspace parent")
        .join("outside-worktree");
    std::fs::create_dir_all(&outside).expect("create outside dir");
    let outside_err = invoke_ipc(
        &webview,
        "remove_worktree",
        json!({"path": outside.to_string_lossy()}),
    )
    .expect_err("arbitrary directory is not a worktree");
    assert!(outside_err
        .as_str()
        .unwrap_or_default()
        .contains("not a worktree of the active repository"));
    assert!(outside.is_dir(), "arbitrary folder must stay untouched");
    let main_path = main_row["path"].as_str().expect("main path").to_owned();
    let main_refusal = invoke_ipc(&webview, "remove_worktree", json!({"path": main_path}))
        .expect_err("main checkout cannot be removed");
    assert!(main_refusal
        .as_str()
        .unwrap_or_default()
        .contains("main checkout"));

    // Removing a listed worktree returns the refreshed snake_case inventory.
    let refreshed = invoke_ipc(&webview, "remove_worktree", json!({"path": created_path}))
        .expect("remove_worktree IPC ok");
    let rows = refreshed["worktrees"]
        .as_array()
        .expect("rows after remove");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["path"] != created_path.as_str()));
    assert!(!Path::new(&created_path).exists());
    assert_eq!(refreshed["worktrees"][0]["is_main"], true);
    assert_eq!(refreshed["worktrees"][0]["is_current"], true);

    let head_removed = invoke_ipc(&webview, "remove_worktree", json!({"path": head_path}))
        .expect("remove second worktree IPC ok");
    assert_eq!(head_removed["worktrees"].as_array().map(Vec::len), Some(1));
    let gone = invoke_ipc(&webview, "remove_worktree", json!({"path": created_path}))
        .expect_err("already removed worktree");
    assert!(gone
        .as_str()
        .unwrap_or_default()
        .contains("not a worktree of the active repository"));

    // A missing `path` (e.g. the wrong snake_case key) is rejected by Tauri's
    // argument parser before the command runs.
    let missing_arg = invoke_ipc(
        &webview,
        "remove_worktree",
        json!({"worktree_path": created_path}),
    )
    .expect_err("missing required path argument");
    assert!(
        missing_arg.is_string() || missing_arg.is_object(),
        "unexpected IPC error payload: {missing_arg}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T48: worktree startup script — project settings + create result over IPC
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_startup_settings_and_create_run_through_ipc() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Non-git workspace → exact clean error for both new commands.
    let non_git_get = invoke_ipc(&webview, "get_worktree_settings", json!({}))
        .expect_err("non-git settings are a clean error");
    assert_eq!(non_git_get, json!("Not a git repository."));
    let non_git_set = invoke_ipc(
        &webview,
        "set_worktree_startup",
        json!({"script": "npm install"}),
    )
    .expect_err("non-git startup save is a clean error");
    assert_eq!(non_git_set, json!("Not a git repository."));

    init_git_workspace(&fixture.workspace);
    let empty = invoke_ipc(&webview, "get_worktree_settings", json!({}))
        .expect("get_worktree_settings IPC ok");
    assert_eq!(empty["startup"], "");
    assert!(empty["config_path"]
        .as_str()
        .is_some_and(|path| path.ends_with("/opencode.toml")));

    // Save a real startup script that records the env paths it received.
    let script = "echo ipc-start\nprintf '%s' \"$TRUONGCODE_WORKTREE_PATH\" > \"$TRUONGCODE_WORKTREE_PATH/ipc-env.txt\"\nprintf '%s' \"$TRUONGCODE_WORKTREE_BASE\" > \"$TRUONGCODE_WORKTREE_PATH/ipc-base.txt\"\nprintf '%s' \"$OPENCODE_WORKTREE_PATH\" > \"$TRUONGCODE_WORKTREE_PATH/ipc-open-env.txt\"";
    let saved = invoke_ipc(&webview, "set_worktree_startup", json!({"script": script}))
        .expect("set_worktree_startup IPC ok");
    assert_eq!(saved["startup"], script);
    assert_eq!(saved["config_path"], empty["config_path"]);

    // Every other project key is preserved on disk (default_model + agents).
    let raw_after =
        std::fs::read_to_string(fixture.workspace.join("opencode.toml")).expect("read config");
    let parsed = raw_after
        .parse::<toml::Table>()
        .expect("project config parses");
    assert!(parsed
        .get("default_model")
        .and_then(toml::Value::as_str)
        .is_some_and(|model| !model.is_empty()));
    assert!(parsed
        .get("agents")
        .and_then(toml::Value::as_table)
        .is_some_and(|agents| agents.contains_key("build")));
    assert_eq!(
        parsed
            .get("worktree")
            .and_then(toml::Value::as_table)
            .and_then(|worktree| worktree.get("startup"))
            .and_then(toml::Value::as_str),
        Some(script)
    );

    // Read back through IPC.
    let loaded =
        invoke_ipc(&webview, "get_worktree_settings", json!({})).expect("get saved startup IPC ok");
    assert_eq!(loaded["startup"], script);

    // Validation crosses as exact clean copy; the file is untouched.
    let too_long = "x".repeat(2001);
    let invalid = invoke_ipc(
        &webview,
        "set_worktree_startup",
        json!({"script": too_long}),
    )
    .expect_err("oversized startup is rejected");
    assert_eq!(
        invalid,
        json!("Startup scripts must be 2000 characters or fewer.")
    );
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("opencode.toml")).expect("config intact"),
        raw_after
    );

    // A missing `script` argument is rejected by Tauri's argument parser.
    let missing = invoke_ipc(
        &webview,
        "set_worktree_startup",
        json!({"startup": "npm i"}),
    );
    assert!(
        missing.is_err(),
        "the command requires `script`, not `startup`"
    );

    // create_worktree returns `{ worktree, startup }` and runs the script once
    // inside the new checkout with the env paths set.
    let created = invoke_ipc(&webview, "create_worktree", json!({"name": "ipc-started"}))
        .expect("create_worktree IPC ok with startup");
    let created_path = created["worktree"]["path"]
        .as_str()
        .expect("created worktree path")
        .to_owned();
    assert_eq!(created["worktree"]["name"], "ipc-started");
    assert_eq!(created["startup"]["status"], "ok");
    assert_eq!(created["startup"]["exit_code"], 0);
    assert_eq!(created["startup"]["truncated"], false);
    assert!(created["startup"]["output"]
        .as_str()
        .unwrap_or_default()
        .contains("ipc-start"));
    assert!(created["startup"]["duration_ms"].is_u64());
    let checkout = Path::new(&created_path);
    assert_eq!(
        std::fs::read_to_string(checkout.join("ipc-env.txt")).expect("env path file"),
        created_path
    );
    let listed = invoke_ipc(&webview, "list_worktrees", json!({})).expect("list IPC");
    let repo_root = listed["repo_root"].as_str().expect("repo root").to_owned();
    assert_eq!(
        std::fs::read_to_string(checkout.join("ipc-base.txt")).expect("env base file"),
        repo_root
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("ipc-open-env.txt")).expect("opencode env file"),
        created_path
    );
    assert!(!fixture.workspace.join("ipc-env.txt").exists());

    // A failing startup script is a normal result: exit code + stderr tail, and
    // the worktree stays created and opens through the existing flow.
    let failing_script = "echo ipc-boom >&2\nexit 3";
    invoke_ipc(
        &webview,
        "set_worktree_startup",
        json!({"script": failing_script}),
    )
    .expect("save failing startup IPC ok");
    let broken = invoke_ipc(&webview, "create_worktree", json!({"name": "ipc-broken"}))
        .expect("create IPC still succeeds when startup fails");
    assert_eq!(broken["startup"]["status"], "failed");
    assert_eq!(broken["startup"]["exit_code"], 3);
    assert!(broken["startup"]["output"]
        .as_str()
        .unwrap_or_default()
        .contains("ipc-boom"));
    let broken_path = broken["worktree"]["path"]
        .as_str()
        .expect("broken worktree path")
        .to_owned();
    assert!(
        Path::new(&broken_path).is_dir(),
        "worktree kept after failure"
    );
    let listed_after = invoke_ipc(&webview, "list_worktrees", json!({})).expect("list IPC");
    assert!(listed_after["worktrees"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["path"] == json!(broken_path))));

    let opened = invoke_ipc(&webview, "open_workspace", json!({"path": broken_path}))
        .expect("the worktree still opens after a failed startup");
    assert_eq!(opened["workspace_path"], broken["worktree"]["path"]);

    // From the linked worktree the settings still resolve the base project
    // config; clearing removes `startup` from it.
    let from_linked = invoke_ipc(&webview, "get_worktree_settings", json!({}))
        .expect("settings from linked worktree IPC ok");
    assert_eq!(from_linked["startup"], failing_script);
    assert_eq!(from_linked["config_path"], empty["config_path"]);
    let cleared = invoke_ipc(&webview, "set_worktree_startup", json!({"script": "   "}))
        .expect("clear startup from linked worktree IPC ok");
    assert_eq!(cleared["startup"], "");
    let after_clear = invoke_ipc(&webview, "get_worktree_settings", json!({}))
        .expect("settings after clear IPC ok");
    assert_eq!(after_clear["startup"], "");

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ===== T34 attachments tests =====

// ---------------------------------------------------------------------------
// T34: image attachments — read_image_attachment + send_prompt IPC wire
// ---------------------------------------------------------------------------

/// Minimal valid PNG signature + payload bytes accepted by the magic check.
const TEST_PNG_BYTES: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
];
const TEST_PNG_BASE64: &str = "iVBORw0KGgoAAAAN";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn read_image_attachment_ipc_returns_validated_base64_and_rejects_bad_paths() {
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");
    let dir = tempfile::tempdir().expect("temp dir");
    let png_path = dir.path().join("red.png");
    std::fs::write(&png_path, TEST_PNG_BYTES).expect("write png");

    let read = invoke_ipc(
        &webview,
        "read_image_attachment",
        json!({"path": png_path.to_string_lossy()}),
    )
    .expect("read_image_attachment IPC ok");
    assert_eq!(read["media_type"], "image/png");
    assert_eq!(read["name"], "red.png");
    assert_eq!(read["size"], TEST_PNG_BYTES.len() as u64);
    assert_eq!(read["data"], TEST_PNG_BASE64);
    assert_eq!(
        crate::attachments::encode_base64(TEST_PNG_BYTES),
        TEST_PNG_BASE64
    );

    let text_path = dir.path().join("notes.txt");
    std::fs::write(&text_path, b"not an image").expect("write text");
    let error = invoke_ipc(
        &webview,
        "read_image_attachment",
        json!({"path": text_path.to_string_lossy()}),
    )
    .expect_err("non-image extension rejected");
    assert_eq!(error.as_str(), Some("Only PNG, JPEG, WebP or GIF images."));

    let relative = invoke_ipc(
        &webview,
        "read_image_attachment",
        json!({"path": "relative/red.png"}),
    )
    .expect_err("relative path rejected");
    assert_eq!(relative.as_str(), Some("Image path must be absolute."));

    // A data-URL payload passed straight through send_prompt is rejected as
    // invalid base64 (the API takes raw base64 only).
    let bad = invoke_ipc(
        &webview,
        "read_image_attachment",
        json!({"path": png_path.to_string_lossy(), "extra": true}),
    )
    .expect("unknown extra arg keys are harmless");
    assert_eq!(bad["name"], "red.png");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_prompt_ipc_with_image_attachments_reaches_provider_persists_and_exports() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("It is red.")),
        ScriptedTurn::new(text_turn("A red square.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // 1. Text + image send through the real IPC command.
    let sent = invoke_ipc(
        &webview,
        "send_prompt",
        json!({
            "prompt": "What colour is this?",
            "attachments": [{
                "media_type": "image/png",
                "name": "red.png",
                "data": TEST_PNG_BASE64
            }]
        }),
    )
    .expect("send_prompt with attachments IPC ok");
    let session_id = sent["session_id"].as_str().expect("session id").to_owned();
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let turn_requests = |provider: &MockProvider| -> Vec<Value> {
        provider
            .requests()
            .into_iter()
            .filter(|body| !body.contains("You create short titles"))
            .map(|body| serde_json::from_str(&body).expect("provider request is JSON"))
            .collect()
    };
    let requests = turn_requests(&provider);
    assert_eq!(requests.len(), 1, "one provider turn request");
    let user = requests[0]["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .find(|message| message["role"] == "user")
        .expect("user message");
    assert_eq!(
        user["content"],
        json!([
            {"type": "text", "text": "What colour is this?"},
            {
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": "image/png",
                    "data": TEST_PNG_BASE64
                }
            }
        ])
    );

    // 2. `bootstrap` and `load_session` return the persisted image part.
    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap IPC ok");
    assert_eq!(
        boot["messages"][0]["parts"],
        json!([
            {"type": "text", "text": "What colour is this?"},
            {
                "type": "image",
                "media_type": "image/png",
                "data": TEST_PNG_BASE64,
                "name": "red.png"
            }
        ])
    );
    let loaded = invoke_ipc(&webview, "load_session", json!({"sessionId": session_id}))
        .expect("load_session IPC ok");
    assert_eq!(loaded["messages"][0]["parts"][1]["type"], "image");
    assert_eq!(loaded["messages"][0]["parts"][1]["data"], TEST_PNG_BASE64);
    assert_eq!(loaded["messages"][0]["parts"][1]["name"], "red.png");

    // 3. Export includes the full image data verbatim.
    let exported_json =
        invoke_ipc(&webview, "export_session_json", json!({})).expect("export_session_json IPC ok");
    let exported: Value =
        serde_json::from_str(exported_json.as_str().expect("export is a JSON string"))
            .expect("export parses as JSON");
    assert_eq!(
        exported["messages"][0]["parts"][1],
        json!({
            "type": "image",
            "media_type": "image/png",
            "data": TEST_PNG_BASE64,
            "name": "red.png"
        })
    );

    // 4. Image-only send: empty prompt is accepted when an image is attached
    // and the user message carries only the image part.
    let sent_only = invoke_ipc(
        &webview,
        "send_prompt",
        json!({
            "prompt": "",
            "attachments": [{
                "media_type": "image/png",
                "name": "only.png",
                "data": TEST_PNG_BASE64
            }]
        }),
    )
    .expect("image-only send_prompt IPC ok");
    assert_eq!(sent_only["session_id"], session_id.as_str());
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = turn_requests(&provider);
    assert_eq!(requests.len(), 2, "two provider turn requests");
    let user = requests[1]["messages"]
        .as_array()
        .expect("messages array")
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .expect("user message");
    assert_eq!(
        user["content"],
        json!([{
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": "image/png",
                "data": TEST_PNG_BASE64
            }
        }])
    );
    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap after image-only");
    let stored_user = boot["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .rfind(|message| message["role"] == "user")
        .expect("image-only user message");
    // No empty text part is invented for the image-only message.
    assert_eq!(
        stored_user["parts"],
        json!([{
            "type": "image",
            "media_type": "image/png",
            "data": TEST_PNG_BASE64,
            "name": "only.png"
        }])
    );

    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_prompt_ipc_rejects_invalid_attachments_before_any_turn_starts() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("unused"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"prompt": "hi", "attachments": [{
                "media_type": "image/svg+xml",
                "data": TEST_PNG_BASE64
            }]}),
            "Only PNG, JPEG, WebP or GIF images.",
        ),
        (
            json!({"prompt": "hi", "attachments": [{
                "media_type": "image/png",
                "data": "not-base64!!"
            }]}),
            "Image data is not valid base64.",
        ),
        (
            json!({"prompt": "hi", "attachments": [{
                "media_type": "image/png",
                "data": "aGVsbG8gd29ybGQ="
            }]}),
            "Image data does not match its declared type.",
        ),
        (
            json!({"prompt": "hi", "attachments": [
                {"media_type": "image/png", "data": TEST_PNG_BASE64},
                {"media_type": "image/png", "data": TEST_PNG_BASE64},
                {"media_type": "image/png", "data": TEST_PNG_BASE64},
                {"media_type": "image/png", "data": TEST_PNG_BASE64},
                {"media_type": "image/png", "data": TEST_PNG_BASE64}
            ]}),
            "You can attach up to 4 images.",
        ),
        // Text-only empty prompt keeps the historical error.
        (json!({"prompt": "   "}), "prompt cannot be empty"),
        (
            json!({"prompt": "hi", "attachments": []}),
            // Empty attachment list with a prompt is fine (checked below).
            "",
        ),
    ];

    for (args, expected) in &cases {
        let result = invoke_ipc(&webview, "send_prompt", args.clone());
        if expected.is_empty() {
            assert!(result.is_ok(), "empty attachment list is valid: {result:?}");
            wait_until_idle(&runtime, EVENT_TIMEOUT).await;
            continue;
        }
        let error = result.expect_err("invalid send_prompt must reject");
        assert_eq!(
            error.as_str(),
            Some(*expected),
            "unexpected error for {args}"
        );
        let boot = runtime.bootstrap().await.expect("bootstrap");
        assert!(!boot.busy, "rejected prompt must not start a turn");
    }

    // No turn request reached the provider for the rejected cases; only the
    // one valid empty-attachments prompt (and possibly a detached title call).
    let turn_requests: Vec<String> = provider
        .requests()
        .into_iter()
        .filter(|body| !body.contains("You create short titles"))
        .collect();
    assert_eq!(turn_requests.len(), 1);
    let body: Value = serde_json::from_str(&turn_requests[0]).expect("request json");
    assert!(!body.to_string().contains("\"image\""));
    assert_eq!(
        body["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .rev()
            .find(|message| message["role"] == "user")
            .expect("user message")["content"],
        json!([{"type": "text", "text": "hi"}])
    );

    provider.shutdown().await;
}

// ===== T36 rewind/fork tests =====

// ---------------------------------------------------------------------------
// T36 — Fork from message + rewind/restore point
// ---------------------------------------------------------------------------

/// Wait until the host-side permission mirror holds one prompt and return it.
async fn wait_for_pending_permission(
    runtime: &AppRuntime,
) -> opencode_core::permission::PermissionRequest {
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        if let Some(request) = runtime.pending_permissions().await.into_iter().next() {
            return request;
        }
        assert!(
            Instant::now() < deadline,
            "permission prompt never reached the host mirror"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn test_message(session_id: Uuid, role: Role, parts: Vec<MessagePart>, created_at: i64) -> Message {
    Message {
        id: Uuid::new_v4(),
        session_id,
        role,
        parts,
        created_at,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_session_from_message_copies_the_turn_prefix_with_fresh_ids_and_leaves_the_source_untouched(
) {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let source = runtime.new_session().await.expect("source session");
    let source_id = source.session.id;
    runtime
        .rename_session("Source thread")
        .await
        .expect("rename source");
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");

    let m1 = test_message(
        source_id,
        Role::User,
        vec![MessagePart::Text {
            text: "first prompt".to_owned(),
        }],
        1_700_000_000_000,
    );
    let m2 = test_message(
        source_id,
        Role::Assistant,
        vec![
            MessagePart::Text {
                text: "calling write".to_owned(),
            },
            MessagePart::ToolCall {
                call_id: "call-1".to_owned(),
                name: "write".to_owned(),
                arguments: json!({"path": "a.txt"}),
            },
            MessagePart::Compaction {
                summary: "summary one".to_owned(),
                compacted_up_to_message_id: m1.id,
            },
        ],
        1_700_000_001_000,
    );
    let m3 = test_message(
        source_id,
        Role::Tool,
        vec![
            MessagePart::ToolResult {
                call_id: "call-1".to_owned(),
                name: "write".to_owned(),
                output: "ok".to_owned(),
                is_error: false,
                truncated: false,
                images: Vec::new(),
            },
            MessagePart::Compaction {
                summary: "summary two".to_owned(),
                compacted_up_to_message_id: m1.id,
            },
        ],
        1_700_000_002_000,
    );
    let m4 = test_message(
        source_id,
        Role::User,
        vec![MessagePart::Text {
            text: "second prompt".to_owned(),
        }],
        1_700_000_003_000,
    );
    let m5 = test_message(
        source_id,
        Role::Assistant,
        vec![
            MessagePart::Text {
                text: "second answer".to_owned(),
            },
            MessagePart::Compaction {
                summary: "summary three".to_owned(),
                compacted_up_to_message_id: m1.id,
            },
        ],
        1_700_000_004_000,
    );
    for message in [&m1, &m2, &m3, &m4, &m5] {
        repository.append_message(message).expect("append source");
    }
    // A subagent child session (own message) must never leak into a fork.
    let mut child_new = opencode_storage::repository::NewSession::new(
        fixture.workspace.to_string_lossy(),
        TEST_MODEL,
    );
    child_new.parent_id = Some(source_id);
    let child = repository
        .create_session(&child_new)
        .expect("child session");
    repository
        .append_message(&test_message(
            child.id,
            Role::User,
            vec![MessagePart::Text {
                text: "subagent prompt".to_owned(),
            }],
            1,
        ))
        .expect("append child");
    let source_before = repository.get_session(source_id).expect("get source");
    let source_messages_before = repository.load_messages(source_id).expect("load source");
    drop(repository);

    // Selecting the assistant of turn one copies the whole first turn
    // (user request, assistant tool call, tool result) with fresh ids.
    let first_fork = runtime
        .fork_session_from_message(&source_id.to_string(), &m2.id.to_string())
        .await
        .expect("fork from assistant message of turn one");
    let first_fork_id = first_fork.session.as_ref().expect("fork session").id;
    assert_ne!(first_fork_id, source_id);
    assert_eq!(
        first_fork.session.as_ref().map(|s| s.title.as_str()),
        Some("Source thread (fork)"),
        "fork keeps the existing `(fork)` naming style"
    );
    assert_eq!(first_fork.session.as_ref().and_then(|s| s.parent_id), None);
    assert_eq!(first_fork.messages.len(), 3, "whole turn one is copied");
    let first_fork_message_ids: Vec<Uuid> = first_fork
        .messages
        .iter()
        .map(|message| message.id)
        .collect();
    assert!(first_fork_message_ids
        .iter()
        .all(|id| !source_messages_before.iter().any(|source| source.id == *id)));
    assert_eq!(first_fork.messages[0].parts[0].kind(), "text");
    assert!(first_fork
        .messages
        .iter()
        .all(|message| !message.parts.iter().any(|part| matches!(
            part,
            MessagePart::Text { text } if text == "subagent prompt"
        ))));
    // Compaction pointers into the copied prefix are remapped to the new ids.
    let copied_first_id = first_fork.messages[0].id;
    match &first_fork.messages[1].parts[2] {
        MessagePart::Compaction {
            compacted_up_to_message_id,
            ..
        } => assert_eq!(*compacted_up_to_message_id, copied_first_id),
        other => panic!("unexpected part: {other:?}"),
    }
    assert!(
        matches!(&first_fork.messages[1].parts[1], MessagePart::ToolCall { call_id, .. } if call_id == "call-1"),
        "tool call copied verbatim"
    );
    assert!(
        matches!(&first_fork.messages[2].parts[0], MessagePart::ToolResult { call_id, .. } if call_id == "call-1"),
        "tool result stays paired with its call"
    );

    // The source is untouched and its snapshots/children were not copied.
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    assert_eq!(
        repository.get_session(source_id).expect("get source"),
        source_before
    );
    assert_eq!(
        repository.load_messages(source_id).expect("load source"),
        source_messages_before
    );
    assert!(repository
        .list_snapshots(first_fork_id)
        .expect("fork snapshots")
        .is_empty());

    // Selecting the last assistant message forks the full two-turn transcript.
    let full_fork = runtime
        .fork_session_from_message(&source_id.to_string(), &m5.id.to_string())
        .await
        .expect("fork from last assistant message");
    let full_fork_id = full_fork.session.as_ref().expect("fork session").id;
    assert_eq!(full_fork.messages.len(), 5);
    match &full_fork.messages[4].parts[1] {
        MessagePart::Compaction {
            compacted_up_to_message_id,
            ..
        } => assert_eq!(*compacted_up_to_message_id, full_fork.messages[0].id),
        other => panic!("unexpected part: {other:?}"),
    }
    assert_eq!(
        full_fork.session.as_ref().map(|s| s.title.as_str()),
        Some("Source thread (fork)")
    );

    // A message from another session is refused even when the session exists,
    // and the failed call creates no fork row.
    let sessions_before_errors = repository.list_sessions().expect("list").len();
    let foreign = runtime
        .fork_session_from_message(&first_fork_id.to_string(), &m1.id.to_string())
        .await
        .expect_err("message of another session");
    assert!(foreign.contains("was not found in session"), "{foreign}");
    let unknown_message = runtime
        .fork_session_from_message(&source_id.to_string(), &Uuid::new_v4().to_string())
        .await
        .expect_err("unknown message id");
    assert!(
        unknown_message.contains("was not found in session"),
        "{unknown_message}"
    );
    let malformed_message = runtime
        .fork_session_from_message(&source_id.to_string(), "not-a-uuid")
        .await
        .expect_err("malformed message id");
    assert!(
        malformed_message.contains("invalid message id"),
        "{malformed_message}"
    );
    let malformed_session = runtime
        .fork_session_from_message("not-a-uuid", &m1.id.to_string())
        .await
        .expect_err("malformed session id");
    assert!(
        malformed_session.contains("invalid session id"),
        "{malformed_session}"
    );
    let unknown_session = runtime
        .fork_session_from_message(&Uuid::new_v4().to_string(), &m1.id.to_string())
        .await
        .expect_err("unknown session id");
    assert!(
        unknown_session.contains("was not found"),
        "{unknown_session}"
    );
    assert_eq!(
        repository.list_sessions().expect("list").len(),
        sessions_before_errors,
        "failed forks leave no stray session rows"
    );
    // The last successful fork is active; the source is still unchanged.
    let active = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(active.session.as_ref().map(|s| s.id), Some(full_fork_id));
    assert_eq!(
        repository.get_session(source_id).expect("get source"),
        source_before
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_session_to_message_restores_the_turn_start_snapshot_and_prunes_later_history() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("note.txt", "first\n")),
        ScriptedTurn::new(text_turn("First done.")),
        ScriptedTurn::new(write_tool_turn("note.txt", "second\n")),
        ScriptedTurn::new(text_turn("Second done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("note.txt", "before\n");
    let (runtime, _sink) = start_runtime(&fixture).await;
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");

    // Turn one: a real write tool call captures the pre-edit snapshot.
    let accepted = runtime
        .send_prompt("first edit")
        .await
        .expect("first prompt accepted");
    let session_id = accepted.session_id;
    let first_request = wait_for_pending_permission(&runtime).await;
    assert!(runtime
        .reply_permission(&first_request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("allow first edit"));
    let after_first = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("note.txt"), "first\n");
    let messages_after_first = repository.load_messages(session_id).expect("load messages");
    let first_user_id = messages_after_first[0].id;
    let first_turn_len = messages_after_first.len();
    let snapshots_after_first = repository
        .list_snapshots(session_id)
        .expect("snapshots after first turn");
    assert_eq!(
        snapshots_after_first.len(),
        1,
        "one pre-edit snapshot per write"
    );

    // Turn two: while it is waiting for permission the turn is busy. Fork and
    // rewind must refuse with the clean copy and must change nothing.
    runtime
        .send_prompt("second edit")
        .await
        .expect("second prompt accepted");
    let second_request = wait_for_pending_permission(&runtime).await;
    // The second turn has already persisted its user prompt and the assistant
    // tool-call row (with step metadata) while the write permission is pending.
    let messages_during_second_turn = repository.load_messages(session_id).expect("load").len();
    let snapshots_during_second_turn = repository.list_snapshots(session_id).expect("list").len();
    assert!(messages_during_second_turn > first_turn_len);
    let busy_fork = runtime
        .fork_session_from_message(&session_id.to_string(), &first_user_id.to_string())
        .await
        .expect_err("fork while busy");
    assert!(
        busy_fork.contains("Turn is running. Stop it first, then fork."),
        "{busy_fork}"
    );
    let busy_rewind = runtime
        .rewind_session_to_message(&session_id.to_string(), &first_user_id.to_string())
        .await
        .expect_err("rewind while busy");
    // T78: rewind restores workspace files, so its busy refusal names the
    // shared workspace (still applies to the displayed turn itself).
    assert_eq!(
        busy_rewind,
        "A turn is running in this workspace. Stop it first, then rewind."
    );
    assert_eq!(
        repository.load_messages(session_id).expect("load").len(),
        messages_during_second_turn,
        "busy refusal must not truncate the transcript"
    );
    assert_eq!(
        repository.list_snapshots(session_id).expect("list").len(),
        snapshots_during_second_turn,
        "busy refusal must not prune snapshots"
    );
    assert_eq!(
        runtime.list_sessions().await.expect("list sessions").len(),
        1,
        "busy refusal must not create a fork"
    );
    assert_eq!(fixture.read_workspace_file("note.txt"), "first\n");
    assert!(runtime
        .reply_permission(&second_request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("allow second edit"));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("note.txt"), "second\n");

    let messages_after_second = repository.load_messages(session_id).expect("load");
    let second_user_index = messages_after_second
        .iter()
        .position(|message| {
            message.role == Role::User
                && message
                    .parts
                    .iter()
                    .any(|part| matches!(part, MessagePart::Text { text } if text == "second edit"))
        })
        .expect("second user prompt persisted");
    assert_eq!(
        second_user_index, first_turn_len,
        "the second turn starts right after the first turn"
    );
    let last_message = messages_after_second.last().expect("last message").clone();
    assert_eq!(last_message.role, Role::Assistant);
    assert_eq!(
        repository.list_snapshots(session_id).expect("list").len(),
        2
    );
    let session_before_rewind = repository
        .get_session(session_id)
        .expect("get")
        .expect("session exists");
    let title_before_rewind = after_first
        .session
        .as_ref()
        .map(|session| session.title.clone())
        .unwrap_or_default();
    let active_title_before = runtime
        .list_sessions()
        .await
        .expect("list")
        .into_iter()
        .find(|session| session.id == session_id)
        .map(|session| session.title)
        .unwrap_or_default();

    // Rewind by selecting the assistant reply of turn two: the backend resolves
    // it to the turn boundary, removes the whole turn, restores the pre-edit
    // snapshot of its first edit and prunes only the removed span's snapshots.
    let rewound = runtime
        .rewind_session_to_message(&session_id.to_string(), &last_message.id.to_string())
        .await
        .expect("rewind to assistant message of second turn");
    assert_eq!(rewound.session.as_ref().map(|s| s.id), Some(session_id));
    assert_eq!(
        rewound.messages.len(),
        second_user_index,
        "the selected turn and later messages are removed"
    );
    assert_eq!(
        fixture.read_workspace_file("note.txt"),
        "first\n",
        "workspace restored to the state at the start of the removed turn"
    );
    assert_eq!(
        repository
            .load_messages(session_id)
            .expect("load after rewind")
            .len(),
        second_user_index
    );
    let snapshots_after_rewind = repository.list_snapshots(session_id).expect("snapshots");
    assert_eq!(snapshots_after_rewind.len(), 1);
    assert_eq!(snapshots_after_rewind[0].id, snapshots_after_first[0].id);
    let session_after_rewind = repository
        .get_session(session_id)
        .expect("get")
        .expect("session exists");
    assert_eq!(
        session_after_rewind.title, session_before_rewind.title,
        "rewind keeps the session title"
    );
    assert_eq!(
        session_after_rewind.mode, session_before_rewind.mode,
        "rewind keeps the mode"
    );
    assert!(session_after_rewind.updated_at > session_before_rewind.updated_at);
    assert_eq!(
        rewound.session.as_ref().map(|s| s.updated_at),
        Some(session_after_rewind.updated_at)
    );
    let _ = (title_before_rewind, active_title_before);

    // Review now reflects the rewound state: baseline = the remaining first
    // snapshot, worktree = "first\n" (the second edit is gone).
    let review = runtime
        .review_session(None)
        .await
        .expect("review after rewind");
    assert_eq!(review.session_id, session_id);
    let paths: Vec<&str> = review.files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(paths, vec!["note.txt"]);
    assert!(review.files[0].diff.contains("+first"));
    assert!(!review.files[0].diff.contains("+second"));

    // Forking the remaining turn creates a new active session; rewinding the
    // now-inactive original is refused instead of restoring the shared
    // workspace underneath the fork.
    let fork = runtime
        .fork_session_from_message(&session_id.to_string(), &first_user_id.to_string())
        .await
        .expect("fork the remaining turn");
    let fork_id = fork.session.as_ref().expect("fork session").id;
    assert_ne!(fork_id, session_id);
    assert_eq!(fork.messages.len(), second_user_index);
    let not_active = runtime
        .rewind_session_to_message(&session_id.to_string(), &first_user_id.to_string())
        .await
        .expect_err("rewind of an inactive session");
    assert!(
        not_active.contains("is not the active session"),
        "{not_active}"
    );
    assert_eq!(
        repository.load_messages(session_id).expect("load").len(),
        second_user_index,
        "refused inactive-session rewind changes nothing"
    );
    runtime
        .open_session_anywhere(&session_id.to_string())
        .await
        .expect("reactivate the original session");

    // Rewind to the first turn's user request: the whole transcript and all
    // snapshots go; the workspace returns to the state before the first edit.
    let cleared = runtime
        .rewind_session_to_message(&session_id.to_string(), &first_user_id.to_string())
        .await
        .expect("rewind to first turn");
    assert!(cleared.messages.is_empty());
    assert_eq!(fixture.read_workspace_file("note.txt"), "before\n");
    assert!(repository
        .list_snapshots(session_id)
        .expect("snapshots")
        .is_empty());
    let empty_review = runtime
        .review_session(None)
        .await
        .expect("review after full rewind");
    assert!(
        empty_review.files.is_empty(),
        "no snapshots remain, so review is empty instead of showing removed edits"
    );
    assert!(
        !fixture.workspace.join(".git").exists(),
        "rewind must never create or touch the workspace .git"
    );

    // Malformed / unknown targets are clean errors.
    let malformed_message = runtime
        .rewind_session_to_message(&session_id.to_string(), "not-a-uuid")
        .await
        .expect_err("malformed message id");
    assert!(
        malformed_message.contains("invalid message id"),
        "{malformed_message}"
    );
    let malformed_session = runtime
        .rewind_session_to_message("not-a-uuid", &first_user_id.to_string())
        .await
        .expect_err("malformed session id");
    assert!(
        malformed_session.contains("invalid session id"),
        "{malformed_session}"
    );
    let unknown_message = runtime
        .rewind_session_to_message(&session_id.to_string(), &Uuid::new_v4().to_string())
        .await
        .expect_err("unknown message id");
    assert!(
        unknown_message.contains("was not found in the active session"),
        "{unknown_message}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_restore_failure_leaves_the_transcript_snapshots_and_session_untouched() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.expect("session");
    runtime
        .rename_session("Broken snapshot")
        .await
        .expect("rename");
    let session_id = session.session.id;
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    let user = test_message(
        session_id,
        Role::User,
        vec![MessagePart::Text {
            text: "first prompt".to_owned(),
        }],
        10,
    );
    let assistant = test_message(
        session_id,
        Role::Assistant,
        vec![MessagePart::Text {
            text: "first answer".to_owned(),
        }],
        11,
    );
    repository.append_message(&user).expect("append user");
    repository
        .append_message(&assistant)
        .expect("append assistant");
    // A snapshot row whose Git tree cannot be read: restoring it fails before
    // any transcript row is touched.
    let broken_snapshot = opencode_core::SnapshotRecord {
        id: Uuid::new_v4(),
        session_id,
        message_id: assistant.id,
        git_tree_oid: "not-a-real-tree-oid".to_owned(),
        files: vec!["note.txt".to_owned()],
        created_at: 12,
    };
    repository
        .insert_snapshot(&broken_snapshot)
        .expect("insert broken snapshot");
    let messages_before = repository.load_messages(session_id).expect("load");
    let session_before = repository.get_session(session_id).expect("get");

    let error = runtime
        .rewind_session_to_message(&session_id.to_string(), &user.id.to_string())
        .await
        .expect_err("broken snapshot restore must fail the rewind");
    assert!(
        error.contains("Could not restore the workspace snapshot; the transcript was not changed"),
        "{error}"
    );
    assert_eq!(
        repository
            .load_messages(session_id)
            .expect("load after failure"),
        messages_before,
        "a failed restore must not truncate messages"
    );
    assert_eq!(
        repository.list_snapshots(session_id).expect("snapshots"),
        vec![broken_snapshot],
        "a failed restore must not prune snapshot rows"
    );
    assert_eq!(
        repository.get_session(session_id).expect("get"),
        session_before,
        "a failed restore must not bump updated_at"
    );
    // The runtime is usable afterwards (no stuck transition/busy flag).
    let usable = runtime
        .bootstrap()
        .await
        .expect("bootstrap after failed rewind");
    assert!(!usable.busy);
    assert_eq!(usable.session.as_ref().map(|s| s.id), Some(session_id));

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_from_message_and_rewind_ipc_commands_are_registered_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    fixture.write_workspace_file("ipc.txt", "before ipc\n");

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let created = invoke_ipc(&webview, "new_session", json!({})).expect("new session");
    let source_id = created["session"]["id"]
        .as_str()
        .expect("source id")
        .to_owned();
    invoke_ipc(&webview, "rename_session", json!({"title": "IPC rewind"})).expect("rename source");
    let db_path = fixture
        .paths
        .data_dir
        .join(opencode_tui::runtime::DB_FILENAME);
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("open repo");
    let source_uuid = Uuid::parse_str(&source_id).expect("uuid");
    let m1 = test_message(
        source_uuid,
        Role::User,
        vec![MessagePart::Text {
            text: "first ipc prompt".to_owned(),
        }],
        1_700_000_000_000,
    );
    let m2 = test_message(
        source_uuid,
        Role::Assistant,
        vec![MessagePart::Text {
            text: "first ipc answer".to_owned(),
        }],
        1_700_000_001_000,
    );
    let m3 = test_message(
        source_uuid,
        Role::User,
        vec![MessagePart::Text {
            text: "second ipc prompt".to_owned(),
        }],
        1_700_000_002_000,
    );
    let m4 = test_message(
        source_uuid,
        Role::Assistant,
        vec![MessagePart::Text {
            text: "second ipc answer".to_owned(),
        }],
        1_700_000_003_000,
    );
    for message in [&m1, &m2, &m3, &m4] {
        repository.append_message(message).expect("append source");
    }

    // Pre-edit snapshot for m4: the workspace has "before ipc\n" and the edit
    // below writes "after ipc\n".
    {
        use opencode_core::SnapshotManager;
        let manager = opencode_storage::snapshots::GitSnapshotManager::new(
            fixture.workspace.clone(),
            fixture.state_root.clone(),
            db_path.clone(),
        )
        .expect("snapshot manager");
        let snapshot = manager
            .snapshot(source_uuid, m4.id, &[fixture.workspace.join("ipc.txt")])
            .await
            .expect("pre-edit snapshot");
        assert_eq!(snapshot.files, vec!["ipc.txt".to_owned()]);
    }
    std::fs::write(fixture.workspace.join("ipc.txt"), "after ipc\n").expect("edit file");
    drop(repository);

    // `fork_session_from_message` takes camelCase `{ sessionId, messageId }`
    // and resolves with a ready snapshot whose active session is the fork.
    let forked = invoke_ipc(
        &webview,
        "fork_session_from_message",
        json!({"sessionId": source_id, "messageId": m2.id.to_string()}),
    )
    .expect("fork_session_from_message IPC ok");
    let fork_id = forked["session"]["id"]
        .as_str()
        .expect("fork id")
        .to_owned();
    assert_ne!(fork_id, source_id);
    assert_eq!(forked["session"]["title"], "IPC rewind (fork)");
    assert_eq!(forked["session"]["parent_id"], Value::Null);
    assert_eq!(forked["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        forked["messages"][0]["parts"][0]["text"],
        "first ipc prompt"
    );
    assert_eq!(
        forked["messages"][1]["parts"][0]["text"],
        "first ipc answer"
    );
    assert_eq!(forked["sessions"].as_array().map(Vec::len), Some(2));

    // `rewind_session_to_message` on the active fork removes the selected turn.
    let copied_last_id = forked["messages"][1]["id"]
        .as_str()
        .expect("copied message id")
        .to_owned();
    let rewound_fork = invoke_ipc(
        &webview,
        "rewind_session_to_message",
        json!({"sessionId": fork_id, "messageId": copied_last_id}),
    )
    .expect("rewind_session_to_message on fork IPC ok");
    assert_eq!(rewound_fork["session"]["id"], fork_id.as_str());
    assert_eq!(rewound_fork["messages"].as_array().map(Vec::len), Some(0));
    assert_eq!(rewound_fork["sessions"].as_array().map(Vec::len), Some(2));

    // Reactivate the source and rewind its second turn over IPC: the real
    // snapshot restores the file and the removed span's rows are pruned.
    invoke_ipc(
        &webview,
        "open_session_anywhere",
        json!({"sessionId": source_id}),
    )
    .expect("reactivate source over IPC");
    let rewound = invoke_ipc(
        &webview,
        "rewind_session_to_message",
        json!({"sessionId": source_id, "messageId": m4.id.to_string()}),
    )
    .expect("rewind_session_to_message IPC ok");
    assert_eq!(rewound["session"]["id"], source_id.as_str());
    assert_eq!(rewound["messages"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        rewound["messages"][1]["parts"][0]["text"],
        "first ipc answer"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.workspace.join("ipc.txt")).expect("read ipc file"),
        "before ipc\n",
        "the pre-edit snapshot is restored to the turn start"
    );
    let repository =
        opencode_storage::repository::SqliteRepository::open(&db_path).expect("reopen repo");
    assert!(
        repository
            .list_snapshots(source_uuid)
            .expect("snapshots after IPC rewind")
            .is_empty(),
        "the removed turn's snapshot row is pruned"
    );

    // Malformed / foreign / missing arguments are clean IPC errors.
    let malformed_message = invoke_ipc(
        &webview,
        "fork_session_from_message",
        json!({"sessionId": source_id, "messageId": "nope"}),
    )
    .expect_err("malformed message id over IPC");
    assert!(
        malformed_message
            .as_str()
            .unwrap_or_default()
            .contains("invalid message id"),
        "{malformed_message}"
    );
    let foreign = invoke_ipc(
        &webview,
        "fork_session_from_message",
        json!({"sessionId": fork_id, "messageId": m1.id.to_string()}),
    )
    .expect_err("foreign message over IPC");
    assert!(
        foreign
            .as_str()
            .unwrap_or_default()
            .contains("was not found in session"),
        "{foreign}"
    );
    let missing = invoke_ipc(
        &webview,
        "rewind_session_to_message",
        json!({"sessionId": source_id}),
    )
    .expect_err("missing messageId over IPC");
    assert!(missing.is_string() || missing.is_object());
    let malformed_session = invoke_ipc(
        &webview,
        "rewind_session_to_message",
        json!({"sessionId": "nope", "messageId": m1.id.to_string()}),
    )
    .expect_err("malformed session id over IPC");
    assert!(
        malformed_session
            .as_str()
            .unwrap_or_default()
            .contains("invalid session id"),
        "{malformed_session}"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T43 — structured questions: pending broker, answer/resume, skip/cancel, IPC
// ---------------------------------------------------------------------------

/// In-memory [`QuestionEventSink`] so the runtime tests can assert the exact
/// `question-asked` / `question-resolved` lifecycle without a webview.
#[derive(Default)]
struct RecordingQuestionSink {
    asked: Mutex<Vec<PendingQuestion>>,
    resolved: Mutex<Vec<QuestionResolved>>,
}

impl RecordingQuestionSink {
    fn asked(&self) -> Vec<PendingQuestion> {
        match self.asked.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn resolved(&self) -> Vec<QuestionResolved> {
        match self.resolved.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

impl QuestionEventSink for RecordingQuestionSink {
    fn asked(&self, pending: &PendingQuestion) {
        if let Ok(mut guard) = self.asked.lock() {
            guard.push(pending.clone());
        }
    }

    fn resolved(&self, resolved: &QuestionResolved) {
        if let Ok(mut guard) = self.resolved.lock() {
            guard.push(resolved.clone());
        }
    }
}

async fn start_runtime_with_questions(
    fixture: &WorkspaceFixture,
    broker: Arc<QuestionBroker>,
) -> (AppRuntime, Arc<RecordingSink>) {
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = AppRuntime::start(
        fixture.options().with_questions(Arc::clone(&broker)),
        event_sink,
    )
    .await;
    (runtime, sink)
}

async fn wait_for_pending_questions(
    runtime: &AppRuntime,
    count: usize,
    timeout: Duration,
) -> Vec<PendingQuestion> {
    let deadline = Instant::now() + timeout;
    loop {
        let pending = runtime.pending_questions();
        if pending.len() >= count {
            return pending;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} pending question(s); have {}",
            pending.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_question_asked(
    sink: &RecordingQuestionSink,
    count: usize,
    timeout: Duration,
) -> Vec<PendingQuestion> {
    let deadline = Instant::now() + timeout;
    loop {
        let asked = sink.asked();
        if asked.len() >= count {
            return asked;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} question-asked event(s); have {}",
            asked.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_question_resolved(
    sink: &RecordingQuestionSink,
    count: usize,
    timeout: Duration,
) -> Vec<QuestionResolved> {
    let deadline = Instant::now() + timeout;
    loop {
        let resolved = sink.resolved();
        if resolved.len() >= count {
            return resolved;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} question-resolved event(s); have {}",
            resolved.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The desktop runtime registers `question`, the turn blocks on it without
/// requesting another provider step, the backend validates answers, and the
/// resumed turn's next provider request carries the answer labels and custom
/// text. Also covers the pending query and stale/unknown/malformed ids.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn question_tool_blocks_the_turn_and_the_model_receives_the_users_answers() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("toolu_q_answer", &two_question_args())),
        ScriptedTurn::new(text_turn("Great - I will use Svelte with auth and search.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let question_sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(question_sink.clone()));
    let (runtime, sink) = start_runtime_with_questions(&fixture, Arc::clone(&broker)).await;

    let accepted = runtime
        .send_prompt("Help me choose a stack")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;

    // The question tool announced a pending question and is waiting.
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let asked_events = wait_for_question_asked(&question_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(asked_events[0].id, pending[0].id);
    assert_eq!(asked_events[0].session_id, session_id);
    assert_eq!(asked_events[0].call_id, "toolu_q_answer");
    assert_eq!(asked_events[0].questions.len(), 2);
    assert_eq!(
        asked_events[0].questions[0].header.as_deref(),
        Some("Framework")
    );
    assert!(!asked_events[0].questions[0].multiple);
    assert!(asked_events[0].questions[0].custom);
    assert!(asked_events[0].questions[1].multiple);
    assert_eq!(asked_events[0].questions[1].options.len(), 3);

    // Still busy, only the first provider request so far, no completed tool yet.
    assert!(runtime.bootstrap().await.expect("snapshot").busy);
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        non_title_requests(&provider).len(),
        1,
        "the next provider step must wait for the user's answer"
    );
    let events = sink.events();
    assert!(event_index(&events, |event| matches!(
        event,
        AgentEvent::ToolCallStarted { name, .. } if name == "question"
    ))
    .is_some());
    assert!(
        event_index(&events, |event| matches!(
            event,
            AgentEvent::ToolCallCompleted { name, .. } if name == "question"
        ))
        .is_none(),
        "the question tool must not complete before it is answered"
    );

    let id = pending[0].id.to_string();

    // Invalid answers are clean errors and leave the question pending.
    let out_of_range = runtime
        .answer_question(
            &id,
            &[
                QuestionAnswerInput {
                    selected: vec![5],
                    custom: None,
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ],
        )
        .await
        .expect_err("out-of-range option index");
    assert!(out_of_range.contains("invalid answer"), "{out_of_range}");
    assert!(out_of_range.contains("option index 5"), "{out_of_range}");
    let count_error = runtime
        .answer_question(
            &id,
            &[QuestionAnswerInput {
                selected: vec![1],
                custom: None,
            }],
        )
        .await
        .expect_err("one answer for two questions");
    assert!(
        count_error.contains("expected 2 answer(s)"),
        "{count_error}"
    );
    let single_error = runtime
        .answer_question(
            &id,
            &[
                QuestionAnswerInput {
                    selected: vec![0, 1],
                    custom: Some("both".to_owned()),
                },
                QuestionAnswerInput {
                    selected: vec![0],
                    custom: None,
                },
            ],
        )
        .await
        .expect_err("single-select ambiguity");
    assert!(single_error.contains("single-select"), "{single_error}");
    assert_eq!(
        runtime.pending_questions().len(),
        1,
        "invalid answers must not clear the pending question"
    );
    assert!(question_sink.resolved().is_empty());

    // Malformed and unknown ids are clean errors.
    let malformed = runtime
        .answer_question("not-a-uuid", &two_question_answers())
        .await
        .expect_err("malformed id");
    assert!(malformed.contains("invalid question id"), "{malformed}");
    let unknown = runtime
        .answer_question(&Uuid::new_v4().to_string(), &two_question_answers())
        .await
        .expect_err("unknown id");
    assert!(unknown.contains("no longer pending"), "{unknown}");
    let unknown_skip = runtime
        .skip_question(&Uuid::new_v4().to_string())
        .await
        .expect_err("unknown skip id");
    assert!(unknown_skip.contains("no longer pending"), "{unknown_skip}");

    // Submit the valid answer set: pending clears, tool resumes and the turn
    // finishes with the model's follow-up.
    let resolved = runtime
        .answer_question(&id, &two_question_answers())
        .await
        .expect("valid answers accepted");
    assert_eq!(resolved.id, pending[0].id);
    assert_eq!(resolved.status, QuestionResolution::Answered);
    assert!(runtime.pending_questions().is_empty());
    let resolved_events = wait_for_question_resolved(&question_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(resolved_events[0].id, pending[0].id);
    assert_eq!(resolved_events[0].status, QuestionResolution::Answered);

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 2, "question step + final answer step");
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!snapshot.busy);
    assert!(runtime.pending_questions().is_empty());
    assert_eq!(
        question_sink.resolved().len(),
        1,
        "exactly one resolution event"
    );

    // The second provider request carries the model-facing answer text with
    // the selected labels and the custom "Other" answer.
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2, "question step + final step");
    let second = &requests[1];
    assert!(
        second.contains("User has answered your questions"),
        "answer text missing from the resumed provider request: {second}"
    );
    assert!(
        second.contains(r#"\"Which framework should we use?\"=\"Svelte\""#),
        "single-select answer missing from the resumed provider request: {second}"
    );
    assert!(
        second.contains(r#"\"Which features do you want?\"=\"Auth, Search, SSO\""#),
        "multi-select + custom answer missing from the resumed provider request: {second}"
    );
    assert!(second.contains("You can now continue with the user's answers in mind."));

    // Persisted transcript: one question tool call, a non-error result with the
    // answers, and the model's final assistant text.
    let tool_result = snapshot
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::ToolResult {
                name,
                output,
                is_error,
                ..
            } if name == "question" => Some((output.clone(), *is_error)),
            _ => None,
        })
        .expect("question tool result persisted");
    assert!(!tool_result.1, "answered question result is not an error");
    assert!(tool_result
        .0
        .contains("\"Which framework should we use?\"=\"Svelte\""));
    assert!(tool_result
        .0
        .contains("\"Which features do you want?\"=\"Auth, Search, SSO\""));
    let assistant_text: String = snapshot
        .messages
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        assistant_text,
        "Great - I will use Svelte with auth and search."
    );
    let tool_calls = snapshot
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .filter(|part| matches!(part, MessagePart::ToolCall { name, .. } if name == "question"))
        .count();
    assert_eq!(tool_calls, 1);

    // ToolCallCompleted output is the model-facing answer text and not an error.
    let events = sink.events();
    let completed = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                name,
                output,
                is_error,
                call_id,
                ..
            } if name == "question" => Some((call_id.clone(), output.clone(), *is_error)),
            _ => None,
        })
        .expect("question tool_call_completed");
    assert_eq!(completed.0, "toolu_q_answer");
    assert!(!completed.2);
    assert!(completed.1.contains("Svelte"));
    assert!(completed.1.contains("SSO"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// Skipping resolves the tool with a clear, non-error "user declined" result;
/// the turn continues and the model sees the decline instead of hanging.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skipped_question_resumes_the_turn_with_a_declined_result() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn(
            "toolu_q_skip",
            &json!({"questions": [{
                "question": "Proceed with the refactor?",
                "header": "Confirm",
                "options": [{"label": "Yes"}, {"label": "No"}]
            }]}),
        )),
        ScriptedTurn::new(text_turn(
            "Understood - I will proceed carefully on my own.",
        )),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let question_sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(question_sink.clone()));
    let (runtime, sink) = start_runtime_with_questions(&fixture, Arc::clone(&broker)).await;

    let accepted = runtime
        .send_prompt("refactor the module")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let id = pending[0].id.to_string();

    let resolved = runtime.skip_question(&id).await.expect("skip accepted");
    assert_eq!(resolved.status, QuestionResolution::Skipped);
    assert!(runtime.pending_questions().is_empty());
    let resolved_events = wait_for_question_resolved(&question_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(resolved_events[0].status, QuestionResolution::Skipped);

    // Duplicate skip is a clean stale error.
    let duplicate = runtime
        .skip_question(&id)
        .await
        .expect_err("skipping twice");
    assert!(duplicate.contains("no longer pending"), "{duplicate}");

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 2);
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!snapshot.busy);

    // The resumed provider request carries the clear decline text (not an
    // "answered" message), so the model knows the user did not answer.
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    let second = &requests[1];
    assert!(
        second.contains("The user declined to answer your questions"),
        "declined text missing from the resumed request: {second}"
    );
    assert!(second.contains("Proceed with the refactor?"));
    assert!(second.contains("Unanswered"));
    assert!(!second.contains("User has answered your questions"));

    let tool_result = snapshot
        .messages
        .iter()
        .flat_map(|message| message.parts.iter())
        .find_map(|part| match part {
            MessagePart::ToolResult {
                name,
                output,
                is_error,
                ..
            } if name == "question" => Some((output.clone(), *is_error)),
            _ => None,
        })
        .expect("question tool result persisted");
    assert!(
        !tool_result.1,
        "a skipped question is a normal non-error result"
    );
    assert!(tool_result
        .0
        .starts_with("The user declined to answer your questions"));
    assert!(tool_result.0.contains("Continue with your best judgment"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// Stop/cancel clears the pending question synchronously, ends the turn as
/// `Cancelled`, never hangs the UI/tool, and the next prompt still runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_turn_clears_the_pending_question_and_the_next_prompt_still_runs() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("toolu_q_cancel", &two_question_args())),
        ScriptedTurn::new(text_turn("Next turn works.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let question_sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(question_sink.clone()));
    let (runtime, sink) = start_runtime_with_questions(&fixture, Arc::clone(&broker)).await;

    let accepted = runtime
        .send_prompt("ask me something")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;

    assert!(runtime.cancel_turn().await.expect("cancel accepted"));
    assert!(
        runtime.pending_questions().is_empty(),
        "Stop clears the pending question immediately"
    );
    let resolved_events = wait_for_question_resolved(&question_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(resolved_events[0].id, pending[0].id);
    assert_eq!(resolved_events[0].status, QuestionResolution::Cancelled);

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { reason, .. } => {
            assert_eq!(reason, TurnStopReason::Cancelled);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // The stale id can no longer be answered or skipped, and the tool result
    // was not delivered as a successful answer.
    let stale = runtime
        .answer_question(&pending[0].id.to_string(), &two_question_answers())
        .await
        .expect_err("stale id after cancel");
    assert!(stale.contains("no longer pending"), "{stale}");
    assert!(!sink.events().iter().any(|event| matches!(
        event,
        AgentEvent::ToolCallCompleted { name, is_error: false, .. } if name == "question"
    )));

    // The cancelled runner is rebuilt for the next prompt; a normal turn runs.
    let next = runtime
        .send_prompt("hello again")
        .await
        .expect("next prompt accepted");
    // The first (cancelled) turn_finished is already in the sink; wait for the
    // completed turn of the rebuilt runner.
    let finished = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::TurnFinished {
                    session_id,
                    steps: 1,
                    reason: TurnStopReason::Completed,
                } if *session_id == next.session_id
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("completed turn_finished for the next prompt");
    assert!(matches!(finished, AgentEvent::TurnFinished { .. }));
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!snapshot.busy);
    assert!(runtime.pending_questions().is_empty());

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// Shutdown resolves/drops a pending question (no stuck tool task) and later
/// answers are clean "shut down" errors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_clears_pending_questions_and_rejects_late_answers() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(question_tool_turn(
        "toolu_q_shutdown",
        &two_question_args(),
    ))])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let question_sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(question_sink.clone()));
    let (runtime, _sink) = start_runtime_with_questions(&fixture, Arc::clone(&broker)).await;

    let _accepted = runtime
        .send_prompt("ask before shutdown")
        .await
        .expect("prompt accepted");
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    assert!(runtime.pending_questions().is_empty());
    let resolved_events = wait_for_question_resolved(&question_sink, 1, EVENT_TIMEOUT).await;
    assert_eq!(resolved_events[0].id, pending[0].id);
    assert_eq!(resolved_events[0].status, QuestionResolution::Cancelled);

    let late = runtime
        .answer_question(&pending[0].id.to_string(), &two_question_answers())
        .await
        .expect_err("late answer after shutdown");
    assert!(late.contains("shut down"), "{late}");
    let late_skip = runtime
        .skip_question(&pending[0].id.to_string())
        .await
        .expect_err("late skip after shutdown");
    assert!(late_skip.contains("shut down"), "{late_skip}");

    provider.shutdown().await;
}

/// The `question` tool is read-only and therefore available in Plan mode too
/// (asking has no side effects), while the shared CLI/TUI `Runtime::build`
/// never registers it (no UI to answer).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn question_tool_is_available_in_plan_mode_but_not_on_the_cli_tui_runtime() {
    // The CLI/TUI runtime built directly by `Runtime::build` has no broker and
    // no `question` tool; the desktop runtime does.
    let fixture = WorkspaceFixture::new("http://127.0.0.1:9");
    let runtime_options = opencode_tui::runtime::RuntimeOptions::new(&fixture.workspace)
        .with_paths(fixture.paths.clone())
        .with_state_root(fixture.state_root.clone());
    let shared = opencode_tui::runtime::Runtime::build(runtime_options)
        .await
        .expect("build shared CLI/TUI runtime");
    let shared_names: Vec<&str> = shared.tools.iter().map(|tool| tool.name()).collect();
    assert!(
        !shared_names.contains(&"question"),
        "CLI/TUI runtime must not expose the desktop-only question tool: {shared_names:?}"
    );
    assert!(shared_names.contains(&"read"));
    shared.shutdown().await;

    // Plan mode keeps the read-only question tool available end to end.
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn(
            "toolu_q_plan",
            &json!({"questions": [{
                "question": "Which area should the plan cover first?",
                "options": [{"label": "Runtime"}, {"label": "UI"}]
            }]}),
        )),
        ScriptedTurn::new(text_turn("The plan will cover the runtime first.")),
    ])
    .await;
    let plan_fixture = WorkspaceFixture::new(&provider.base_url);
    let question_sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(question_sink.clone()));
    let (runtime, sink) = start_runtime_with_questions(&plan_fixture, Arc::clone(&broker)).await;
    let mode = runtime
        .switch_mode(AgentMode::Plan)
        .await
        .expect("switch to plan");
    assert_eq!(mode, AgentMode::Plan);
    let accepted = runtime
        .send_prompt("plan the work")
        .await
        .expect("plan prompt accepted");
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let id = pending[0].id.to_string();
    let answered = runtime
        .answer_question(
            &id,
            &[QuestionAnswerInput {
                selected: vec![0],
                custom: None,
            }],
        )
        .await
        .expect("plan-mode answer accepted");
    assert_eq!(answered.status, QuestionResolution::Answered);
    let finished = wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("User has answered your questions"));
    assert!(
        requests[1].contains(r#"\"Which area should the plan cover first?\"=\"Runtime\""#),
        "plan-mode answer missing from the resumed request: {}",
        requests[1]
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

/// Full JS → Tauri command → `AppRuntime` → `TauriQuestionSink` → Tauri event
/// round trip with the mock Tauri runtime: `pending_questions` (camelCase
/// `questionId` on `answer_question`), invalid-answer clean JS error keeping
/// the question pending, answer, skip, stale errors, and the real
/// `question-asked` / `question-resolved` payloads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn question_ipc_commands_and_events_round_trip_through_the_mock_tauri_runtime() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("toolu_q_ipc", &two_question_args())),
        ScriptedTurn::new(text_turn("IPC answers received.")),
        ScriptedTurn::new(question_tool_turn(
            "toolu_q_ipc_skip",
            &json!({"questions": [{
                "question": "Continue with the next step?",
                "header": "Continue",
                "options": [{"label": "Yes"}, {"label": "No"}]
            }]}),
        )),
        ScriptedTurn::new(text_turn("Skipped - moving on.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let question_sink: Arc<dyn QuestionEventSink> =
        Arc::new(TauriQuestionSink::new(app.handle().clone()));
    let broker = Arc::new(QuestionBroker::new(question_sink));
    let sink = Arc::new(RecordingSink::new());
    let event_sink: Arc<dyn EventSink> = sink.clone();
    let runtime = Arc::new(
        AppRuntime::start(
            fixture.options().with_questions(Arc::clone(&broker)),
            event_sink,
        )
        .await,
    );
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");
    // The frontend uses `@tauri-apps/api` `listen()`, which registers an
    // `EventTarget::Any` listener; `listen_any` mirrors that and receives the
    // `emit_to(webview("main"))` question events (an app-level `listen` only
    // hears `EventTarget::App` events).
    let captured_asked: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let asked_sink = Arc::clone(&captured_asked);
    app.listen_any(crate::QUESTION_ASKED_EVENT, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match asked_sink.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });
    let captured_resolved: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let resolved_sink = Arc::clone(&captured_resolved);
    app.listen_any(crate::QUESTION_RESOLVED_EVENT, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match resolved_sink.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });

    // No pending questions on a fresh host.
    let empty =
        invoke_ipc(&webview, "pending_questions", json!({})).expect("pending_questions IPC ok");
    assert_eq!(empty, json!([]));

    let sent = invoke_ipc(&webview, "send_prompt", json!({"prompt": "choose a stack"}))
        .expect("send_prompt IPC ok");
    let session_id = sent["session_id"].as_str().expect("session id").to_owned();

    // `question-asked` reaches a real Tauri listener with the documented payload.
    let asked = wait_for_captured_event(&captured_asked, |_| true, EVENT_TIMEOUT).await;
    assert_eq!(asked["session_id"], session_id.as_str());
    assert_eq!(asked["call_id"], "toolu_q_ipc");
    assert!(asked["created_at"].is_i64());
    assert!(asked["id"].is_string());
    let id = asked["id"].as_str().expect("question id").to_owned();
    assert_eq!(
        asked["questions"][0]["question"],
        "Which framework should we use?"
    );
    assert_eq!(asked["questions"][0]["header"], "Framework");
    assert_eq!(asked["questions"][0]["multiple"], false);
    assert_eq!(asked["questions"][0]["custom"], true);
    assert_eq!(asked["questions"][0]["options"][0]["label"], "React");
    assert_eq!(
        asked["questions"][0]["options"][0]["description"],
        "Component UI"
    );
    assert_eq!(asked["questions"][1]["multiple"], true);

    // `pending_questions` returns the same payload for reload/reconnect.
    let pending =
        invoke_ipc(&webview, "pending_questions", json!({})).expect("pending_questions IPC ok");
    assert_eq!(pending.as_array().map(Vec::len), Some(1));
    assert_eq!(pending[0]["id"], id.as_str());
    assert_eq!(
        pending[0]["questions"][0]["question"],
        "Which framework should we use?"
    );
    assert_eq!(
        pending[0]["questions"][1]["options"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );

    // JS `questionId` maps to Rust `question_id`; invalid answers are a clean
    // JS error and leave the question pending.
    let bad = invoke_ipc(
        &webview,
        "answer_question",
        json!({
            "questionId": id,
            "answers": [
                {"selected": [9], "custom": null},
                {"selected": [0], "custom": null}
            ]
        }),
    )
    .expect_err("invalid answer is a clean IPC error");
    assert!(
        bad.as_str().unwrap_or_default().contains("invalid answer"),
        "{bad:?}"
    );
    let still =
        invoke_ipc(&webview, "pending_questions", json!({})).expect("pending_questions IPC ok");
    assert_eq!(still.as_array().map(Vec::len), Some(1));

    // Submit the valid answer set through IPC.
    let answered = invoke_ipc(
        &webview,
        "answer_question",
        json!({
            "questionId": id,
            "answers": [
                {"selected": [1], "custom": null},
                {"selected": [0, 2], "custom": "SSO"}
            ]
        }),
    )
    .expect("answer_question IPC ok");
    assert_eq!(answered["id"], id.as_str());
    assert_eq!(answered["status"], "answered");
    let resolved = wait_for_captured_event(
        &captured_resolved,
        |event| event["id"] == id.as_str(),
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(resolved["status"], "answered");
    let cleared =
        invoke_ipc(&webview, "pending_questions", json!({})).expect("pending_questions IPC ok");
    assert_eq!(cleared, json!([]));
    // Stale and malformed ids are clean JS errors.
    let stale = invoke_ipc(
        &webview,
        "answer_question",
        json!({"questionId": id, "answers": [{"selected": [0]}, {"selected": [0]}]}),
    )
    .expect_err("stale id");
    assert!(
        stale
            .as_str()
            .unwrap_or_default()
            .contains("no longer pending"),
        "{stale:?}"
    );
    let malformed = invoke_ipc(
        &webview,
        "skip_question",
        json!({"questionId": "not-a-uuid"}),
    )
    .expect_err("malformed id");
    assert!(
        malformed
            .as_str()
            .unwrap_or_default()
            .contains("invalid question id"),
        "{malformed:?}"
    );

    // Let the first turn finish, then start a second question turn and skip it
    // through IPC (`skip_question` with `questionId`).
    let first_finished = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::TurnFinished {
                    reason: TurnStopReason::Completed,
                    steps: 2,
                    ..
                }
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("first turn finished");
    assert!(matches!(first_finished, AgentEvent::TurnFinished { .. }));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    let second = invoke_ipc(&webview, "send_prompt", json!({"prompt": "continue"}))
        .expect("second send_prompt IPC ok");
    assert_eq!(second["session_id"], session_id.as_str());
    let asked_two = wait_for_captured_event(
        &captured_asked,
        |event| event["call_id"] == "toolu_q_ipc_skip",
        EVENT_TIMEOUT,
    )
    .await;
    let second_id = asked_two["id"]
        .as_str()
        .expect("second question id")
        .to_owned();
    let skipped = invoke_ipc(&webview, "skip_question", json!({"questionId": second_id}))
        .expect("skip_question IPC ok");
    assert_eq!(skipped["id"], second_id.as_str());
    assert_eq!(skipped["status"], "skipped");
    let resolved_skip = wait_for_captured_event(
        &captured_resolved,
        |event| event["id"] == second_id.as_str(),
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(resolved_skip["status"], "skipped");

    let second_finished = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::TurnFinished {
                    reason: TurnStopReason::Completed,
                    steps: 2,
                    ..
                }
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("second turn finished");
    assert!(matches!(second_finished, AgentEvent::TurnFinished { .. }));
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!snapshot.busy);
    assert!(runtime.pending_questions().is_empty());

    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 4);
    assert!(requests[1].contains("User has answered your questions"));
    assert!(requests[1].contains(r#"\"Which framework should we use?\"=\"Svelte\""#));
    assert!(requests[3].contains("The user declined to answer your questions"));
    assert!(requests[3].contains("Continue with the next step?"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T55 — mid-turn steer (`steer_prompt`)
// ---------------------------------------------------------------------------

/// T55: a steer accepted while a tool is waiting on permission is injected at
/// the next step boundary: persisted as a normal user message between the tool
/// result and the continuation assistant message, visible in the next provider
/// request, announced with `steer_injected`, and reported before the turn ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_prompt_is_injected_at_the_next_step_boundary_and_persisted_in_order() {
    let steer = "After the tool finishes, reply with exactly STEER_OK";
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("note.txt", "after\n")),
        ScriptedTurn::new(text_turn("STEER_OK")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    // Clean error before any turn exists.
    let idle = runtime
        .steer_prompt("nothing is running")
        .await
        .expect_err("idle steer is refused");
    assert_eq!(idle, "No turn is running.");

    let accepted = runtime
        .send_prompt("please write note.txt")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;

    // The write tool asks for permission: the turn is busy and blocked inside
    // the step, so the steer waits for the next step boundary.
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("permission_requested forwarded");
    let request_id = match requested {
        AgentEvent::PermissionRequested { request } => request.id.to_string(),
        other => panic!("unexpected event: {other:?}"),
    };

    let steered = runtime
        .steer_prompt(steer)
        .await
        .expect("steer accepted while busy");
    assert_eq!(steered.session_id, session_id);
    assert_ne!(steered.message_id, Uuid::nil());

    // Nothing is persisted or announced before the step boundary: the tool is
    // still waiting on its permission answer.
    let during = runtime.bootstrap().await.expect("bootstrap while busy");
    assert!(
        !during.messages.iter().any(|message| {
            message
                .parts
                .iter()
                .any(|part| matches!(part, MessagePart::Text { text } if text == steer))
        }),
        "steer is not persisted before the boundary"
    );
    assert!(
        !sink
            .events()
            .iter()
            .any(|event| matches!(event, AgentEvent::SteerInjected { .. })),
        "steer_injected is emitted only when the message is saved"
    );

    let delivered = runtime
        .reply_permission(&request_id, PermissionDecision::Allow)
        .await
        .expect("permission reply accepted");
    assert!(delivered);

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 2, "tool step + steered continuation step");
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!snapshot.busy);

    // Persisted order: prompt, tool call, tool result, steer, steered answer.
    let roles: Vec<Role> = snapshot
        .messages
        .iter()
        .map(|message| message.role)
        .collect();
    assert_eq!(
        roles,
        vec![
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::User,
            Role::Assistant
        ]
    );
    let persisted_steer = &snapshot.messages[3];
    assert_eq!(persisted_steer.id, steered.message_id);
    assert!(persisted_steer.created_at > 0);
    assert!(
        persisted_steer
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Text { text } if text == steer)),
        "steer persisted as a normal user message"
    );
    let final_text: String = snapshot
        .messages
        .last()
        .expect("final assistant message")
        .parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(final_text, "STEER_OK");

    // The second provider request contains the steer after the tool result and
    // still pairs the tool call with its result.
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2, "one steered continuation provider call");
    assert!(
        !requests[0].contains(steer),
        "the first step cannot contain a steer submitted later"
    );
    let body: Value = serde_json::from_str(&requests[1]).expect("request JSON");
    let wire = body["messages"].as_array().expect("wire messages");
    assert_eq!(
        wire.len(),
        3,
        "user, assistant tool call, user tool result + steer"
    );
    assert_eq!(wire[0]["role"], "user");
    assert_eq!(wire[1]["role"], "assistant");
    assert_eq!(wire[2]["role"], "user");
    let blocks = wire[2]["content"]
        .as_array()
        .expect("last user content blocks");
    let tool_result_at = blocks
        .iter()
        .position(|block| block["type"] == "tool_result")
        .expect("tool result block present");
    let steer_at = blocks
        .iter()
        .position(|block| {
            block["type"] == "text" && block["text"].as_str().is_some_and(|text| text == steer)
        })
        .expect("steer text block present");
    assert!(
        tool_result_at < steer_at,
        "the steer follows the tool results on the wire"
    );
    let tool_call_id = wire[1]["content"]
        .as_array()
        .and_then(|content| {
            content
                .iter()
                .find(|block| block["type"] == "tool_use")
                .map(|block| block["id"].clone())
        })
        .expect("tool_use block in the assistant step");
    assert_eq!(
        blocks[tool_result_at]["tool_use_id"], tool_call_id,
        "the tool call/result pairing stays valid with a steer between steps"
    );

    // Event order: tool completed -> steer injected -> steered text -> finished.
    let events = sink.events();
    let tool_completed_at = event_index(
        &events,
        |event| matches!(event, AgentEvent::ToolCallCompleted { name, .. } if name == "write"),
    )
    .expect("tool_call_completed recorded");
    let injected_at = event_index(&events, |event| {
        matches!(
            event,
            AgentEvent::SteerInjected { session_id: id, message_id, text }
                if *id == session_id && *message_id == steered.message_id && text == steer
        )
    })
    .expect("steer_injected recorded with the receipt id");
    let finished_at = event_index(&events, |event| {
        matches!(event, AgentEvent::TurnFinished { session_id: id, .. } if *id == session_id)
    })
    .expect("turn_finished recorded");
    let final_delta_at = event_index(
        &events,
        |event| matches!(event, AgentEvent::TextDelta { delta, .. } if delta.contains("STEER")),
    );
    assert!(tool_completed_at < injected_at);
    assert!(injected_at < finished_at);
    if let Some(delta_at) = final_delta_at {
        assert!(
            injected_at < delta_at,
            "steer is announced before the answer streams"
        );
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::SteerInjected { .. }))
            .count(),
        1,
        "a steer is injected exactly once"
    );

    // Reload keeps the same ordered transcript, with no duplicate user row.
    let reloaded = runtime.bootstrap().await.expect("reload");
    let user_texts: Vec<&str> = reloaded
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(user_texts, vec!["please write note.txt", steer]);

    // After the turn the channel is closed: a late steer is refused cleanly and
    // nothing is persisted.
    let late = runtime
        .steer_prompt("too late")
        .await
        .expect_err("idle steer after completion is refused");
    assert_eq!(late, "No turn is running.");
    let after = runtime
        .bootstrap()
        .await
        .expect("bootstrap after late steer");
    assert_eq!(after.messages.len(), reloaded.messages.len());

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T55: validation and pending cap are clean errors; a burst of steers is
/// delivered FIFO in one continuation step and never extends `max_steps`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_prompt_validates_and_batches_multiple_steers_fifo() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("draft answer"), Duration::from_millis(900)),
        ScriptedTurn::new(text_turn("STEER_OK")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let accepted = runtime
        .send_prompt("first prompt")
        .await
        .expect("first prompt accepted");
    let session_id = accepted.session_id;
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    // Validation while busy: whitespace-only and over-long prompts are refused
    // by the prompt itself (not deferred), and nothing is queued or persisted.
    let empty = runtime
        .steer_prompt("   \n\t ")
        .await
        .expect_err("whitespace-only steer refused");
    assert_eq!(empty, "Prompt cannot be empty.");
    let too_long = format!("{}x", "x".repeat(50_000));
    let long = runtime
        .steer_prompt(&too_long)
        .await
        .expect_err("over-long steer refused");
    assert_eq!(long, "Prompt is too long to steer.");

    let texts = [
        "alpha steer",
        "bravo steer",
        "charlie steer",
        "delta steer",
        "echo steer",
    ];
    let mut ids = Vec::new();
    for text in texts {
        let receipt = runtime
            .steer_prompt(text)
            .await
            .unwrap_or_else(|error| panic!("steer `{text}` accepted: {error}"));
        assert_eq!(receipt.session_id, session_id);
        ids.push(receipt.message_id);
    }
    let full = runtime
        .steer_prompt("foxtrot steer")
        .await
        .expect_err("pending cap reached");
    assert!(
        full.contains("Too many steers are already waiting"),
        "clean cap error: {full}"
    );
    assert_eq!(
        full,
        "Too many steers are already waiting for the next step (max 5)."
    );

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(
                steps, 2,
                "five steers are batched into one continuation step"
            );
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // Persisted FIFO after the original prompt and the draft assistant step.
    let user_texts: Vec<String> = snapshot
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        user_texts,
        vec![
            "first prompt".to_owned(),
            "alpha steer".to_owned(),
            "bravo steer".to_owned(),
            "charlie steer".to_owned(),
            "delta steer".to_owned(),
            "echo steer".to_owned(),
        ]
    );
    let persisted_ids: Vec<Uuid> = snapshot
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .skip(1)
        .map(|message| message.id)
        .collect();
    assert_eq!(
        persisted_ids, ids,
        "receipt ids are the persisted message ids"
    );

    let requests = non_title_requests(&provider);
    assert_eq!(
        requests.len(),
        2,
        "all steers share one continuation provider call"
    );
    let body = &requests[1];
    let mut last = 0usize;
    for text in texts {
        let at = body
            .find(text)
            .unwrap_or_else(|| panic!("steer `{text}` visible in the next provider request"));
        assert!(at >= last, "steers are visible to the model in FIFO order");
        last = at;
    }

    let injected: Vec<(Uuid, String)> = sink
        .events()
        .iter()
        .filter_map(|event| match event {
            AgentEvent::SteerInjected {
                message_id, text, ..
            } => Some((*message_id, text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        injected,
        ids.iter()
            .copied()
            .zip(texts.iter().map(|text| (*text).to_owned()))
            .collect::<Vec<_>>()
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T55: Stop/cancel clears pending un-injected steers (nothing persisted, no
/// `steer_injected`), refuses new steers while stopping, and the next turn is
/// unaffected.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_on_a_cancelled_turn_clears_pending_steers_and_never_persists_them() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("never delivered"), Duration::from_secs(2)),
        ScriptedTurn::new(text_turn("after cancel")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let accepted = runtime
        .send_prompt("cancel me")
        .await
        .expect("prompt accepted");
    let session_id = accepted.session_id;
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    let receipt = runtime
        .steer_prompt("pending before stop")
        .await
        .expect("steer accepted while running");
    assert_eq!(receipt.session_id, session_id);

    let signalled = runtime.cancel_turn().await.expect("cancel signalled");
    assert!(signalled);
    // While the cancellation drains, a steer is refused with the stopping
    // message (or the idle message once the turn task already exited); both
    // make the frontend fall back to its follow-up queue.
    let during_cancel = runtime
        .steer_prompt("steer while stopping")
        .await
        .expect_err("a stopping turn cannot be steered");
    assert!(
        during_cancel == "The turn is already stopping." || during_cancel == "No turn is running.",
        "clean stopping error: {during_cancel}"
    );

    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { reason, .. } => {
            assert_eq!(reason, TurnStopReason::Cancelled);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);

    // Neither the accepted pending steer nor the refused one was persisted or
    // announced.
    assert!(
        !idle.messages.iter().any(|message| {
            message.parts.iter().any(|part| {
                matches!(part, MessagePart::Text { text } if text.contains("steer") || text.contains("pending before stop"))
            })
        }),
        "un-injected steers never reach persisted history"
    );
    assert!(
        !sink
            .events()
            .iter()
            .any(|event| matches!(event, AgentEvent::SteerInjected { .. })),
        "no steer_injected for a steer dropped by Stop"
    );
    let late = runtime
        .steer_prompt("after cancel")
        .await
        .expect_err("cancelled turn is over");
    assert_eq!(late, "No turn is running.");

    // The next turn rebuilds the runner with a fresh cancellation token; no
    // pending steer leaks into it.
    runtime
        .send_prompt("try again")
        .await
        .expect("follow-up accepted");
    let completed = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::TurnFinished {
                    reason: TurnStopReason::Completed,
                    ..
                }
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("follow-up turn completed");
    assert!(matches!(completed, AgentEvent::TurnFinished { .. }));
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let user_texts: Vec<String> = after
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        user_texts,
        vec!["cancel me".to_owned(), "try again".to_owned()]
    );
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(
        !requests[1].contains("pending before stop"),
        "the cleared steer never reaches a later provider request"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T55: a steer racing the end of a turn is refused cleanly, persists nothing
/// and emits no `steer_injected`; the workspace stays usable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_prompt_after_the_turn_ended_is_clean_and_never_persisted() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("done"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let accepted = runtime.send_prompt("hello").await.expect("prompt accepted");
    let finished = wait_for_turn_finished(&sink, accepted.session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let snapshot = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let before = snapshot.messages.len();

    let late = runtime
        .steer_prompt("late steer")
        .await
        .expect_err("a finished turn cannot be steered");
    assert_eq!(late, "No turn is running.");

    let after = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(
        after.messages.len(),
        before,
        "a refused steer persists nothing"
    );
    assert!(
        !sink
            .events()
            .iter()
            .any(|event| matches!(event, AgentEvent::SteerInjected { .. })),
        "no steer_injected event for a refused steer"
    );
    let user_messages = after
        .messages
        .iter()
        .filter(|message| message.role == Role::User)
        .count();
    assert_eq!(user_messages, 1);

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T56: background session viewing while a turn runs
// ---------------------------------------------------------------------------

/// Seed a global config allowing `shell` silently so the slow `bash sleep`
/// scripted tool can hold a turn open without a permission prompt.
fn allow_shell_permissions(fixture: &WorkspaceFixture) {
    std::fs::create_dir_all(
        fixture
            .paths
            .global_config
            .parent()
            .expect("global config parent"),
    )
    .expect("create config dir");
    std::fs::write(
        &fixture.paths.global_config,
        "[permissions]\nshell = \"allow\"\n",
    )
    .expect("seed shell allow");
}

/// Wait until a scripted slow tool started (the turn is genuinely mid-flight).
async fn wait_for_tool_started(
    sink: &RecordingSink,
    session_id: Uuid,
    tool: &str,
    timeout: Duration,
) {
    wait_for_event(
        sink,
        |event| {
            matches!(
                event,
                AgentEvent::ToolCallStarted { session_id: id, name, .. }
                    if *id == session_id && name.as_str() == tool
            )
        },
        timeout,
    )
    .await
    .expect("tool_call_started event");
}

/// Wait for a `turn_finished` for `session_id` emitted at or after `from`
/// (the recording sink is cumulative, so re-running a turn in the same session
/// must not match an earlier finish).
async fn wait_for_turn_finished_from(
    sink: &RecordingSink,
    session_id: Uuid,
    from: usize,
    timeout: Duration,
) -> AgentEvent {
    let deadline = Instant::now() + timeout;
    loop {
        let events = sink.events();
        if let Some(found) = events.iter().skip(from).find(|event| {
            matches!(
                event,
                AgentEvent::TurnFinished { session_id: id, .. } if *id == session_id
            )
        }) {
            return found.clone();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a new turn_finished for `{session_id}`"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Concatenated persisted assistant prose for a transcript.
fn assistant_prose(messages: &[crate::dto::MessageDto]) -> String {
    messages
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .flat_map(|message| message.parts.iter())
        .filter_map(|part| match part {
            MessagePart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// Whether a persisted user message with exactly `text` exists.
fn has_user_text(messages: &[crate::dto::MessageDto], expected: &str) -> bool {
    messages.iter().any(|message| {
        message.role == Role::User
            && message
                .parts
                .iter()
                .any(|part| matches!(part, MessagePart::Text { text } if text == expected))
    })
}

/// Poll `bootstrap` over the mock Tauri IPC until the runtime reports idle.
async fn wait_for_ipc_idle(webview: &WebviewWindow<MockRuntime>) -> Value {
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        let snapshot = invoke_ipc(webview, "bootstrap", json!({})).expect("bootstrap IPC ok");
        if snapshot["busy"] == json!(false) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "runtime stayed busy over IPC: {snapshot}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// T56 core: viewing another same-workspace/same-model session while a turn
/// runs must not cancel it. The turn completes and persists in the background,
/// the displayed session/transcript never changes, `running_session_id` is
/// reported by bootstrap/snapshot, sends/steers from the viewed session are
/// refused cleanly, and the viewed session's runner is ready after the hidden
/// turn finishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn viewing_another_session_while_busy_keeps_the_turn_running_and_finishes_in_background() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 0.7")),
        ScriptedTurn::new(text_turn("A final answer")),
        ScriptedTurn::new(text_turn("B follow-up answer")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    // Two same-model sessions in the same workspace; A runs the slow turn and
    // B is the session the user will view for a while.
    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;
    let loaded = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load session A");
    assert_eq!(loaded.session.id, session_a.id);
    assert!(!loaded.busy);
    assert_eq!(loaded.running_session_id, None);

    let accepted = runtime
        .send_prompt("run the slow command in A")
        .await
        .expect("prompt accepted in A");
    assert_eq!(accepted.session_id, session_a.id);
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    // Switch to B mid-turn: no cancel, no rebuild, still busy with A running.
    let viewed = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("viewing B while A runs must succeed");
    assert_eq!(viewed.session.id, session_b.id);
    assert_eq!(viewed.model_id, TEST_MODEL);
    // T70: `busy` reports the displayed session (B idle); A is in the list.
    assert!(!viewed.busy, "the displayed session B is idle");
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);
    assert!(
        viewed.messages.is_empty(),
        "A's transcript must never bleed into B"
    );

    let snapshot = runtime
        .bootstrap()
        .await
        .expect("bootstrap while viewing B");
    assert_eq!(
        snapshot.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert!(!snapshot.busy);
    assert_eq!(snapshot.running_session_id, Some(session_a.id));
    assert_eq!(snapshot.running_session_ids, vec![session_a.id.to_string()]);
    assert!(snapshot.messages.is_empty());
    assert!(
        snapshot
            .sessions
            .iter()
            .any(|session| session.id == session_a.id),
        "the running session stays in the workspace list"
    );

    // T70: steer targets the displayed session only; B is idle, so a steer is
    // refused cleanly with the per-session message while A keeps running.
    let steer_error = runtime
        .steer_prompt("must not steer from B")
        .await
        .expect_err("steer while displayed session is idle must be refused");
    assert_eq!(steer_error, "No turn is running in this session.");
    assert!(
        runtime
            .running_turns_debug()
            .await
            .iter()
            .any(|(id, ..)| *id == session_a.id),
        "A keeps running after a refused steer from B"
    );

    // The turn really completed in the background (not cancelled by the switch).
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(reason, TurnStopReason::Completed, "switch must not cancel");
            assert_eq!(steps, 2, "bash step + final answer step");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let events = sink.events();
    assert!(
        events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallCompleted { session_id, name, is_error, .. }
                if *session_id == session_a.id && name == "bash" && !*is_error
        )),
        "the slow bash tool completed in the background"
    );

    // Background finish: no auto-jump, viewed transcript untouched, running
    // identity cleared, and the viewed session's runner is ready for a send.
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert!(idle.running_session_ids.is_empty());
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert!(idle.messages.is_empty(), "B stays empty after A finished");
    assert!(idle
        .sessions
        .iter()
        .any(|session| session.id == session_a.id));
    assert!(idle
        .sessions
        .iter()
        .any(|session| session.id == session_b.id));

    let follow_up = runtime
        .send_prompt("follow up in B")
        .await
        .expect("sending in the viewed session works after the background finish");
    assert_eq!(follow_up.session_id, session_b.id);
    let b_finished = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        b_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let b_idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        b_idle.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert_eq!(assistant_prose(&b_idle.messages), "B follow-up answer");
    assert!(has_user_text(&b_idle.messages, "follow up in B"));

    // Returning to A shows the full persisted background transcript.
    let returned = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A after background finish");
    assert_eq!(returned.session.id, session_a.id);
    assert!(!returned.busy);
    assert_eq!(returned.running_session_id, None);
    assert!(has_user_text(
        &returned.messages,
        "run the slow command in A"
    ));
    assert_eq!(assistant_prose(&returned.messages), "A final answer");
    assert!(
        returned.messages.iter().any(|message| {
            message.role == Role::Tool
                && message.parts.iter().any(|part| {
                    matches!(
                        part,
                        MessagePart::ToolResult { name, is_error, .. }
                            if name == "bash" && !*is_error
                    )
                })
        }),
        "the persisted transcript carries the background tool result"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T56: returning to the running session mid-turn keeps the same running
/// runner/task (busy stays true, Stop/Steer remain available) and steering
/// injects at the next step boundary into the persisted transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn returning_to_the_running_session_mid_turn_keeps_busy_and_allows_steer() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 0.7")),
        ScriptedTurn::new(text_turn("A answer after steer")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("start A")
        .await
        .expect("prompt accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    // Away to B, then back to A while the bash tool still runs.
    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("view B mid-turn");
    let back = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A mid-turn");
    assert_eq!(back.session.id, session_a.id);
    assert!(back.busy, "returning mid-turn keeps the composer busy");
    assert_eq!(back.running_session_id, Some(session_a.id));
    assert!(
        has_user_text(&back.messages, "start A"),
        "mid-turn load returns the persisted prompt"
    );
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, .. } if *session_id == session_a.id
        )),
        "no turn_finished was emitted by switching away and back"
    );

    // Steer while viewing the running session: accepted and injected at the
    // next step boundary, persisted as a user message in order.
    let steer_text = "also mention the logs";
    let receipt = runtime
        .steer_prompt(steer_text)
        .await
        .expect("steer while viewing the running session is accepted");
    assert_eq!(receipt.session_id, session_a.id);
    let injected = wait_for_event(
        &sink,
        |event| {
            matches!(
                event,
                AgentEvent::SteerInjected { session_id, message_id, text }
                    if *session_id == session_a.id && *message_id == receipt.message_id && text == steer_text
            )
        },
        EVENT_TIMEOUT,
    )
    .await
    .expect("steer_injected event");
    assert!(matches!(injected, AgentEvent::SteerInjected { .. }));

    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert_eq!(idle.running_session_id, None);
    assert_eq!(assistant_prose(&idle.messages), "A answer after steer");
    assert!(has_user_text(&idle.messages, "start A"));
    assert!(has_user_text(&idle.messages, steer_text));
    // The steered user message is persisted before the final assistant answer.
    let steer_index =
        idle.messages
            .iter()
            .position(|message| {
                message.role == Role::User
                    && message.parts.iter().any(
                        |part| matches!(part, MessagePart::Text { text } if text == steer_text),
                    )
            })
            .expect("steer persisted");
    let final_index = idle
        .messages
        .iter()
        .rposition(|message| {
            message.role == Role::Assistant
                && message
                    .parts
                    .iter()
                    .any(|part| matches!(part, MessagePart::Text { text } if text.contains("after steer")))
        })
        .expect("final answer persisted");
    assert!(
        steer_index < final_index,
        "steer precedes the continuation answer"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T56: Stop while viewing the running session cancels it as today, and the
/// next prompt works (the cancelled runner is rebuilt); a new prompt also runs
/// after a Stop issued through the API while another session is displayed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_while_viewing_the_running_session_cancels_then_the_next_prompt_runs() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 2")),
        ScriptedTurn::new(text_turn("after stop")),
        ScriptedTurn::new(bash_tool_turn("sleep 2")),
        ScriptedTurn::new(text_turn("B after hidden cancel")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("stop me")
        .await
        .expect("prompt accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    // Away to B and back to A, then Stop (the composer Stop path).
    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("view B");
    let back = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A");
    assert!(back.busy);
    assert!(runtime.cancel_turn().await.expect("cancel accepted"));
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert!(!runtime.cancel_turn().await.expect("idle cancel"));

    // The cancelled runner's token is spent; the next prompt in A rebuilds it.
    let before_second = sink.events().len();
    runtime
        .send_prompt("try again in A")
        .await
        .expect("next prompt accepted");
    let second =
        wait_for_turn_finished_from(&sink, session_a.id, before_second, EVENT_TIMEOUT).await;
    assert!(matches!(
        second,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle_a = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(assistant_prose(&idle_a.messages), "after stop");

    // Cancel through the API while viewing another session: the background
    // turn stops, the viewed session is untouched, and a send there works.
    let before_hidden = sink.events().len();
    runtime
        .send_prompt("stop in background")
        .await
        .expect("A slow prompt accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;
    let viewed = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("view B while A runs");
    // T70: B is idle, so Stop from B does nothing and A keeps running; switch
    // to A and Stop its own turn.
    assert!(!viewed.busy);
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);
    assert!(
        !runtime
            .cancel_turn()
            .await
            .expect("cancel from viewed B is a no-op"),
        "Stop targets the displayed session; B is idle"
    );
    assert!(
        runtime
            .running_turns_debug()
            .await
            .iter()
            .any(|(id, ..)| *id == session_a.id),
        "A keeps running after a no-op Stop from B"
    );
    let back_a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("switch to A to stop it");
    assert!(back_a.busy);
    assert!(
        runtime.cancel_turn().await.expect("cancel in A"),
        "Stop targets A's running turn"
    );
    let cancelled =
        wait_for_turn_finished_from(&sink, session_a.id, before_hidden, EVENT_TIMEOUT).await;
    assert!(matches!(
        cancelled,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    let b_idle = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("back to B");
    assert!(!b_idle.busy);
    assert_eq!(b_idle.running_session_id, None);
    assert!(b_idle.running_session_ids.is_empty());
    assert_eq!(b_idle.session.id, session_b.id);
    assert!(b_idle.messages.is_empty(), "cancelling A never touches B");

    runtime
        .send_prompt("send in B after hidden cancel")
        .await
        .expect("send in B after hidden cancel works");
    let b_finished = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        b_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let b_done = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(assistant_prose(&b_done.messages), "B after hidden cancel");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T64: while a turn runs on one model, a session recorded on another catalog
/// model is displayed through a **separate display runtime** — the running
/// turn, runtime and task are untouched. The turn completes hidden, the viewed
/// session stays displayed with its own effective model, a send there uses
/// that model, and returning to the running session reconciles the model when
/// idle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_model_session_is_viewable_while_busy_and_usable_after_hidden_finish() {
    // T70: while A sleeps in bash, a concurrent send in B takes the second
    // scripted turn, so the script order is A-bash, B-answer, A-answer, A-again.
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 1.2")),
        ScriptedTurn::new(text_turn("B cheap-model answer")),
        ScriptedTurn::new(text_turn("A model-one answer")),
        ScriptedTurn::new(text_turn("A resumed on test model")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    // A is recorded on TEST_MODEL while B is recorded on CHEAP_MODEL, and the
    // runtime ends on TEST_MODEL (`set_model` updates the active session's
    // model, so switch away from the session that must keep its recorded model).
    let session_a = runtime.new_session().await.expect("session A").session;
    runtime
        .set_model(CHEAP_MODEL)
        .await
        .expect("switch to cheap");
    let session_b = runtime.new_session().await.expect("session B").session;
    assert_eq!(session_b.model_id, CHEAP_MODEL);
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A on cheap runtime");
    runtime
        .set_model(TEST_MODEL)
        .await
        .expect("switch back to test model");
    let snapshot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(snapshot.model_id, TEST_MODEL);
    assert_eq!(
        snapshot.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert_eq!(
        snapshot
            .session
            .as_ref()
            .map(|session| session.model_id.as_str()),
        Some(TEST_MODEL)
    );

    runtime
        .send_prompt("run in A on the test model")
        .await
        .expect("prompt accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    // View B (another catalog model) while A's turn is running: the host
    // builds a display runtime for CHEAP_MODEL instead of refusing or
    // cancelling. The running runtime keeps its turn alive in the background.
    let viewed = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("viewing B on another model while A runs must succeed");
    assert_eq!(viewed.session.id, session_b.id);
    assert_eq!(
        viewed.model_id, CHEAP_MODEL,
        "effective model for the target"
    );
    // T70: per-displayed-session busy; A is listed as running.
    assert!(!viewed.busy, "viewed B is idle while A runs");
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);
    assert!(
        viewed.messages.is_empty(),
        "A's transcript never bleeds into B"
    );
    let snapshot_b = runtime
        .bootstrap()
        .await
        .expect("bootstrap while viewing B");
    assert_eq!(snapshot_b.model_id, CHEAP_MODEL);
    assert_eq!(
        snapshot_b.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert!(!snapshot_b.busy);
    assert_eq!(snapshot_b.running_session_id, Some(session_a.id));
    assert_eq!(
        snapshot_b.running_session_ids,
        vec![session_a.id.to_string()]
    );
    assert!(snapshot_b.messages.is_empty());
    let (display_ws, running_ws, background_bridge, display_model, running_model) =
        runtime.runtime_slots_debug().await;
    assert_eq!(display_model.as_deref(), Some(CHEAP_MODEL));
    assert_eq!(running_model.as_deref(), Some(TEST_MODEL));
    assert_eq!(display_ws, running_ws, "same workspace, two runtime slots");
    assert!(
        background_bridge,
        "the running runtime's bridge stays alive while its workspace is hidden"
    );
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, .. } if *session_id == session_a.id
        )),
        "switching to the other model must not cancel the turn"
    );

    // T70: B is idle, so a steer is refused per-session; a send in B starts
    // B's own turn concurrently while A is still running, on B's model.
    let steer_error = runtime
        .steer_prompt("must not steer from B")
        .await
        .expect_err("steer from the idle viewed session is refused");
    assert_eq!(steer_error, "No turn is running in this session.");
    let b_accepted = runtime
        .send_prompt("answer in B while A runs")
        .await
        .expect("send in the idle viewed session starts a concurrent turn");
    assert_eq!(b_accepted.session_id, session_b.id);
    let b_finished = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        b_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    // B finished while A was still running: two turns ran concurrently, A is
    // still in the registry.
    assert!(
        runtime
            .running_turns_debug()
            .await
            .iter()
            .any(|(id, ..)| *id == session_a.id),
        "A keeps running while B's turn completed concurrently"
    );

    // The hidden turn completes; the display runtime + B stay, both turn
    // runtimes are flushed and retired after their joins.
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert!(idle.running_session_ids.is_empty());
    assert_eq!(idle.workspace_path, snapshot_b.workspace_path);
    assert_eq!(
        idle.model_id, CHEAP_MODEL,
        "display runtime keeps B's model"
    );
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert_eq!(
        assistant_prose(&idle.messages),
        "B cheap-model answer",
        "B's concurrent turn transcript stays in B"
    );
    let (_, running_ws_after, background_bridge_after, _, _) = runtime.runtime_slots_debug().await;
    assert_eq!(
        running_ws_after, None,
        "turn runtimes retired after both finishes"
    );
    assert!(
        !background_bridge_after,
        "turn bridges retired after both finishes"
    );

    // Returning to A while idle reconciles the runtime/model to A's TEST_MODEL
    // and A's full persisted transcript is there.
    let returned = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A after the hidden finish");
    assert_eq!(returned.session.id, session_a.id);
    assert_eq!(returned.model_id, TEST_MODEL, "A's recorded model restored");
    assert!(!returned.busy);
    assert_eq!(returned.running_session_id, None);
    assert_eq!(assistant_prose(&returned.messages), "A model-one answer");
    let mark = sink.events().len();
    runtime
        .send_prompt("answer in A again")
        .await
        .expect("send in A after returning");
    let a_finished = wait_for_turn_finished_from(&sink, session_a.id, mark, EVENT_TIMEOUT).await;
    assert!(matches!(
        a_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let a_idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        assistant_prose(&a_idle.messages),
        "A model-one answerA resumed on test model"
    );
    let models: Vec<String> = non_title_requests(&provider)
        .iter()
        .map(|body| request_model(body))
        .collect();
    assert_eq!(
        models,
        vec![
            TEST_MODEL.to_owned(),
            CHEAP_MODEL.to_owned(),
            TEST_MODEL.to_owned(),
            TEST_MODEL.to_owned()
        ],
        "A start on TEST, concurrent B turn on CHEAP, A final step on TEST, A again on TEST"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T64: cross-workspace viewing while busy. The running turn keeps its own
/// runtime + bridge; a display runtime is built for the target workspace,
/// events from the hidden running turn still flow, the hidden turn finishes and
/// persists without auto-jumping, returning mid-turn switches the display back
/// to the running runtime (Steer works there), a new session can be created in
/// the displayed workspace, the hidden finish retires the background runtime
/// and leaves the displayed workspace usable, and returning after the finish
/// restores the running workspace's full transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_workspace_viewing_while_busy_keeps_the_turn_running_and_returns() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 1.8")),
        ScriptedTurn::new(text_turn("A finished across workspaces")),
        ScriptedTurn::new(text_turn("New workspace-two thread answer")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    // Session C lives in another workspace.
    let other_workspace = fixture.add_workspace("workspace-other");
    runtime
        .open_workspace(&other_workspace.to_string_lossy())
        .await
        .expect("open other workspace");
    let session_c = runtime.new_session().await.expect("session C").session;
    let original = runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("back to original workspace");
    let original_workspace = original.workspace_path.clone();
    let session_a = runtime.new_session().await.expect("session A").session;

    runtime
        .send_prompt("run in workspace one")
        .await
        .expect("prompt accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;
    let events_before_hidden = sink.events().len();

    // Open a session in another workspace while A's turn runs: allowed, no
    // cancel; a display runtime is built for the other workspace.
    let opened = runtime
        .open_session_anywhere(&session_c.id.to_string())
        .await
        .expect("opening another workspace's session while busy must succeed");
    let workspace_two = opened.workspace_path.clone();
    assert!(
        workspace_two.ends_with("workspace-other"),
        "{workspace_two}"
    );
    assert_eq!(
        opened.session.as_ref().map(|session| session.id),
        Some(session_c.id)
    );
    assert!(!opened.busy, "viewed C is idle while A runs");
    assert_eq!(opened.running_session_id, Some(session_a.id));
    assert_eq!(opened.running_session_ids, vec![session_a.id.to_string()]);
    assert!(opened.messages.is_empty());
    assert!(
        opened
            .sessions
            .iter()
            .all(|session| session.id != session_a.id),
        "snapshot sessions are the displayed workspace's sessions"
    );
    let (display_ws, running_ws, background_bridge, _, _) = runtime.runtime_slots_debug().await;
    assert_eq!(display_ws.as_deref(), Some(workspace_two.as_str()));
    assert_eq!(running_ws.as_deref(), Some(original_workspace.as_str()));
    assert!(
        background_bridge,
        "running runtime keeps its bridge while hidden"
    );
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, .. } if *session_id == session_a.id
        )),
        "opening another workspace must not cancel the turn"
    );
    let boot = runtime
        .bootstrap()
        .await
        .expect("bootstrap while viewing C");
    assert_eq!(boot.workspace_path, workspace_two);
    assert_eq!(
        boot.session.as_ref().map(|session| session.id),
        Some(session_c.id)
    );
    assert!(!boot.busy);
    assert_eq!(boot.running_session_id, Some(session_a.id));
    assert_eq!(boot.running_session_ids, vec![session_a.id.to_string()]);
    assert!(boot.messages.is_empty());

    // T70: C is idle, so a steer from it is a clean per-session refusal (its
    // send would start a concurrent turn; the scripted provider turns are kept
    // for A and the new-session follow-up below).
    let steer_error = runtime
        .steer_prompt("must not steer from C")
        .await
        .expect_err("steer while viewing another workspace's idle session is refused");
    assert_eq!(steer_error, "No turn is running in this session.");

    // Mid-turn return to the running session ("Go to running"): switch the
    // display back to the running runtime and retire the other-workspace display
    // runtime; the same running turn is still busy and steerable.
    let back = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to the running session across workspaces");
    assert_eq!(back.session.id, session_a.id);
    assert!(back.busy, "returning mid-turn keeps busy");
    assert_eq!(back.running_session_id, Some(session_a.id));
    let (display_ws_back, running_ws_back, background_bridge_back, _, _) =
        runtime.runtime_slots_debug().await;
    assert_eq!(display_ws_back, running_ws_back);
    assert_eq!(
        display_ws_back.as_deref(),
        Some(original_workspace.as_str())
    );
    assert!(
        background_bridge_back,
        "A's turn bridge is alive while the session is displayed and running"
    );
    let steer_receipt = runtime
        .steer_prompt("steer after returning to workspace one")
        .await
        .expect("steer while viewing the running session");

    // Hide the running turn again by re-opening the other workspace, then
    // create a new session in the **displayed** workspace while A still runs.
    let reopened = runtime
        .open_session_anywhere(&session_c.id.to_string())
        .await
        .expect("re-open other workspace while A runs");
    assert_eq!(reopened.workspace_path, workspace_two);
    assert!(!reopened.busy);
    assert_eq!(reopened.running_session_id, Some(session_a.id));
    assert_eq!(reopened.running_session_ids, vec![session_a.id.to_string()]);
    let created = runtime
        .new_session()
        .await
        .expect("new session in the displayed workspace while A runs");
    assert!(!created.busy, "the new session itself is idle");
    assert_eq!(created.running_session_id, Some(session_a.id));
    assert_eq!(created.running_session_ids, vec![session_a.id.to_string()]);
    assert_ne!(created.session.id, session_c.id);
    assert_ne!(created.session.id, session_a.id);
    assert!(created.messages.is_empty());
    let snapshot_new = runtime
        .bootstrap()
        .await
        .expect("bootstrap new session in B");
    assert_eq!(snapshot_new.workspace_path, workspace_two);
    assert_eq!(
        snapshot_new.session.as_ref().map(|session| session.id),
        Some(created.session.id)
    );
    assert!(!snapshot_new.busy);
    assert_eq!(snapshot_new.running_session_id, Some(session_a.id));
    assert_eq!(
        snapshot_new.running_session_ids,
        vec![session_a.id.to_string()]
    );
    assert!(snapshot_new.messages.is_empty());
    assert!(snapshot_new
        .sessions
        .iter()
        .any(|session| session.id == session_c.id));
    assert!(!snapshot_new
        .sessions
        .iter()
        .any(|session| session.id == session_a.id));

    // The hidden A turn finishes while the new workspace-two session is shown:
    // its events reached the frontend through the background bridge, the
    // displayed session/workspace did not change, and the background runtime is
    // retired.
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let hidden_events: Vec<AgentEvent> = sink
        .events()
        .into_iter()
        .skip(events_before_hidden)
        .collect();
    assert!(
        hidden_events.iter().any(|event| matches!(
            event,
            AgentEvent::ToolCallCompleted { session_id, name, .. }
                if *session_id == session_a.id && name == "bash"
        )),
        "hidden tool events reached the bridge while another workspace was displayed"
    );
    assert!(
        sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::SteerInjected { session_id, message_id, .. }
                if *session_id == session_a.id && *message_id == steer_receipt.message_id
        )),
        "the steer accepted while the running session was displayed was injected"
    );
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert_eq!(
        idle.workspace_path, workspace_two,
        "no auto-jump after hidden finish"
    );
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(created.session.id)
    );
    assert!(idle.messages.is_empty());
    let (_, running_ws_after, background_bridge_after, _, _) = runtime.runtime_slots_debug().await;
    assert_eq!(
        running_ws_after, None,
        "background runtime retired after finish"
    );
    assert!(
        !background_bridge_after,
        "background bridge retired after finish"
    );

    // The new session in the displayed workspace is usable right after the
    // hidden finish (runner + display runtime already installed).
    runtime
        .send_prompt("follow up in the new workspace-two thread")
        .await
        .expect("send in the new workspace-two session after hidden finish");
    let new_finished = wait_for_turn_finished(&sink, created.session.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        new_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let new_idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        assistant_prose(&new_idle.messages),
        "New workspace-two thread answer"
    );

    // Return to A's workspace after the finish: the persisted transcript has
    // the final answer and the steered user message; a new turn runs there.
    let returned = runtime
        .open_session_anywhere(&session_a.id.to_string())
        .await
        .expect("return to workspace one after finish");
    assert_eq!(returned.workspace_path, original_workspace);
    assert_eq!(
        returned.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert!(!returned.busy);
    assert_eq!(returned.running_session_id, None);
    assert_eq!(
        assistant_prose(&returned.messages),
        "A finished across workspaces"
    );
    assert!(has_user_text(&returned.messages, "run in workspace one"));
    assert!(has_user_text(
        &returned.messages,
        "steer after returning to workspace one"
    ));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T56: a pending `question` survives switching to another session, stays
/// answerable through the host broker while the other session is displayed,
/// and the turn resumes in the background without touching the viewed
/// transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn question_stays_answerable_while_viewing_another_session() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn("toolu_q_bg", &two_question_args())),
        ScriptedTurn::new(text_turn("Resumed after background answer")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let question_sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(question_sink.clone()));
    let (runtime, sink) = start_runtime_with_questions(&fixture, Arc::clone(&broker)).await;

    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("ask me a question")
        .await
        .expect("prompt accepted");
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    let question_id = pending[0].id.to_string();
    assert_eq!(pending[0].session_id, session_a.id);

    // View B while the question tool blocks A's turn.
    let viewed = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("view B while A waits on a question");
    assert_eq!(viewed.session.id, session_b.id);
    assert!(!viewed.busy, "viewed B is idle while A waits on a question");
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);
    assert!(viewed.messages.is_empty());
    assert_eq!(
        runtime.pending_questions().len(),
        1,
        "the pending question is still returned while viewing another session"
    );

    // Answer it through the existing host API: the turn resumes in A.
    let resolved = runtime
        .answer_question(&question_id, &two_question_answers())
        .await
        .expect("question answer accepted while viewing B");
    assert_eq!(resolved.id, pending[0].id);
    assert_eq!(resolved.status, QuestionResolution::Answered);

    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert!(
        idle.messages.is_empty(),
        "A's resumed answer never lands in B"
    );
    assert!(runtime.pending_questions().is_empty());

    let returned = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A");
    assert_eq!(
        assistant_prose(&returned.messages),
        "Resumed after background answer"
    );
    let events = sink.events();
    assert!(
        event_index(&events, |event| matches!(
            event,
            AgentEvent::ToolCallCompleted { name, output, .. }
                if name == "question" && output.contains("Svelte")
        ))
        .is_some(),
        "the answered question tool completed with the chosen labels"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T56: a permission prompt raised by the background running session is still
/// shown/answerable while another session is displayed; the decision lets the
/// turn continue in the background and never writes into the viewed session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permission_prompt_stays_answerable_while_viewing_another_session() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("background.txt", "allowed in background\n")),
        ScriptedTurn::new(text_turn("After background permission")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("write background.txt")
        .await
        .expect("prompt accepted");

    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("permission_requested event");
    let request = match requested {
        AgentEvent::PermissionRequested { request } => request,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(request.session_id, session_a.id);
    assert_eq!(request.action, PermissionAction::Edit);
    assert!(!fixture.workspace.join("background.txt").exists());

    // Switch to B while A is blocked on the permission prompt.
    let viewed = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("view B while A waits on permission");
    assert!(!viewed.busy, "viewed B is idle while A waits on permission");
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);
    assert!(viewed.messages.is_empty());
    let snapshot = runtime
        .bootstrap()
        .await
        .expect("bootstrap while permission pending");
    assert_eq!(
        snapshot.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert!(!snapshot.busy);
    assert_eq!(snapshot.running_session_id, Some(session_a.id));
    assert_eq!(snapshot.running_session_ids, vec![session_a.id.to_string()]);
    assert_eq!(
        runtime.pending_permissions().await.len(),
        1,
        "the host still mirrors the pending permission while another session is displayed"
    );

    let delivered = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("permission answered while viewing B");
    assert!(delivered);
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert_eq!(
        fixture.read_workspace_file("background.txt"),
        "allowed in background\n"
    );
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    assert!(
        idle.messages.is_empty(),
        "the permission notice never lands in B"
    );
    assert!(runtime.pending_permissions().await.is_empty());

    let returned = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A");
    assert_eq!(
        assistant_prose(&returned.messages),
        "After background permission"
    );
    assert!(has_user_text(&returned.messages, "write background.txt"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T56: shutdown still cancels and joins the running turn when another session
/// is displayed (the viewed idle runner is not the one that must be cancelled).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_while_viewing_another_session_cancels_the_background_turn() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("never delivered"),
        Duration::from_secs(5),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("shut down while hidden")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    let viewed = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("view B");
    assert!(!viewed.busy);
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);

    tokio::time::timeout(Duration::from_secs(8), runtime.shutdown())
        .await
        .expect("shutdown cancels the hidden running turn without waiting for the 5s provider");
    let error = runtime.bootstrap().await.expect_err("runtime shut down");
    assert!(error.contains("shut down"), "{error}");
    let send_error = runtime
        .send_prompt("anything")
        .await
        .expect_err("runtime shut down");
    assert!(send_error.contains("shut down"), "{send_error}");

    provider.shutdown().await;
}

/// T56 IPC wire: `SessionDetail` and `WorkspaceSnapshot` carry `busy` and
/// `running_session_id`; `load_session` while busy displays B without
/// cancelling A; `send_prompt`/`steer_prompt` from B reject with the clean
/// cross-session messages; answering A's permission from B lets the turn
/// finish in the background (no auto-jump), and returning to A loads the final
/// persisted transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_session_viewing_round_trips_through_mock_tauri_ipc() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn(
            "ipc-background.txt",
            "via background ipc\n",
        )),
        ScriptedTurn::new(text_turn("IPC background done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let listener_captured = Arc::clone(&captured);
    app.listen(crate::AGENT_EVENT_NAME, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match listener_captured.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Two sessions in the same workspace; the workbench displays B while A
    // owns the running turn.
    let session_a = invoke_ipc(&webview, "new_session", json!({})).expect("new_session A IPC ok")
        ["session"]["id"]
        .as_str()
        .expect("A id")
        .to_owned();
    let session_b = invoke_ipc(&webview, "new_session", json!({})).expect("new_session B IPC ok")
        ["session"]["id"]
        .as_str()
        .expect("B id")
        .to_owned();
    assert_ne!(session_a, session_b);
    let loaded_a = invoke_ipc(&webview, "load_session", json!({"sessionId": session_a}))
        .expect("load_session A IPC ok");
    assert_eq!(loaded_a["session"]["id"], session_a.as_str());
    assert_eq!(loaded_a["busy"], false);
    assert!(loaded_a["running_session_id"].is_null());
    assert_eq!(loaded_a["messages"], json!([]));

    let sent = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "write the hidden file"}),
    )
    .expect("send_prompt IPC ok");
    assert_eq!(sent["session_id"], session_a.as_str());

    // A is blocked on the permission prompt; the turn is genuinely mid-flight.
    let requested = wait_for_captured_event(
        &captured,
        |event| event["type"] == "permission_requested",
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(requested["request"]["session_id"], session_a.as_str());
    let request_id = requested["request"]["id"]
        .as_str()
        .expect("permission request id")
        .to_owned();
    assert!(!fixture.workspace.join("ipc-background.txt").exists());

    // `load_session` B while busy: no cancellation, running identity reported.
    let viewed = invoke_ipc(&webview, "load_session", json!({"sessionId": session_b}))
        .expect("load_session B while A runs IPC ok");
    assert_eq!(viewed["session"]["id"], session_b.as_str());
    assert_eq!(viewed["busy"], false);
    assert_eq!(viewed["running_session_id"], session_a.as_str());
    assert_eq!(viewed["running_session_ids"], json!([session_a]));
    assert_eq!(viewed["messages"], json!([]));

    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap IPC ok");
    assert_eq!(boot["session"]["id"], session_b.as_str());
    assert_eq!(boot["busy"], false);
    assert_eq!(boot["running_session_id"], session_a.as_str());
    assert_eq!(boot["running_session_ids"], json!([session_a]));
    assert_eq!(boot["messages"], json!([]));

    // `open_session_anywhere` for the same workspace also stays on B while busy.
    let opened = invoke_ipc(
        &webview,
        "open_session_anywhere",
        json!({"sessionId": session_b}),
    )
    .expect("open_session_anywhere B while busy IPC ok");
    assert_eq!(opened["session"]["id"], session_b.as_str());
    assert_eq!(opened["busy"], false);
    assert_eq!(opened["running_session_id"], session_a.as_str());
    assert_eq!(opened["running_session_ids"], json!([session_a]));

    // T70: the viewed session is idle; a steer targets the displayed session
    // only and is refused per-session while A keeps running.
    let steer_refused = invoke_ipc(&webview, "steer_prompt", json!({"prompt": "wrong session"}))
        .expect_err("steer from the viewed idle session must reject");
    assert_eq!(
        steer_refused.as_str(),
        Some("No turn is running in this session.")
    );

    // A permission prompt for the hidden running session is still answerable.
    let replied = invoke_ipc(
        &webview,
        "reply_permission",
        json!({"requestId": request_id, "decision": "allow"}),
    )
    .expect("reply_permission IPC ok");
    assert_eq!(replied, json!(true));
    let finished = wait_for_captured_event(
        &captured,
        |event| {
            event["type"] == "turn_finished"
                && event["session_id"] == session_a.as_str()
                && event["reason"] == "completed"
        },
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(finished["steps"], 2);
    assert_eq!(
        fixture.read_workspace_file("ipc-background.txt"),
        "via background ipc\n"
    );

    // Background finish: no auto-jump; B stays displayed and empty, running
    // identity is cleared.
    let idle = wait_for_ipc_idle(&webview).await;
    assert_eq!(idle["session"]["id"], session_b.as_str());
    assert_eq!(idle["busy"], false);
    assert!(idle["running_session_id"].is_null());
    assert_eq!(idle["messages"], json!([]));

    // Returning to A loads the full persisted background transcript.
    let returned = invoke_ipc(&webview, "load_session", json!({"sessionId": session_a}))
        .expect("load_session A after background finish IPC ok");
    assert_eq!(returned["session"]["id"], session_a.as_str());
    assert_eq!(returned["busy"], false);
    assert!(returned["running_session_id"].is_null());
    let returned_messages = returned["messages"].as_array().expect("messages array");
    assert!(returned_messages.iter().any(|message| {
        message["role"] == "user" && message["parts"][0]["text"] == "write the hidden file"
    }));
    assert!(returned_messages.iter().any(|message| {
        message["role"] == "assistant"
            && message["parts"].as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|part| part["text"] == "IPC background done.")
            })
    }));
    let idle_cancel = invoke_ipc(&webview, "cancel_turn", json!({})).expect("cancel_turn IPC ok");
    assert_eq!(idle_cancel, json!(false));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T64: `new_session` while a turn is running creates + displays a new empty
/// session in the **current workspace** without cancelling the running turn.
/// The running indicator/identity stays, the new session gets a usable runner,
/// and a send there works after the hidden turn finishes; returning to the
/// running session shows its full persisted transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_session_while_running_creates_and_displays_without_cancelling() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 0.9")),
        ScriptedTurn::new(text_turn("A final answer")),
        ScriptedTurn::new(text_turn("N follow-up answer")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_a = runtime.new_session().await.expect("session A").session;
    runtime
        .send_prompt("run the slow command in A")
        .await
        .expect("prompt accepted in A");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    // New session while viewing the running session: created + displayed
    // without cancelling A, with the running identity reported.
    let created = runtime
        .new_session()
        .await
        .expect("new_session while running must not cancel the turn");
    assert_ne!(created.session.id, session_a.id);
    assert!(!created.busy, "the new session itself is idle");
    assert_eq!(created.running_session_id, Some(session_a.id));
    assert_eq!(created.running_session_ids, vec![session_a.id.to_string()]);
    assert_eq!(created.model_id, TEST_MODEL);
    assert!(created.messages.is_empty());
    let snapshot = runtime
        .bootstrap()
        .await
        .expect("bootstrap new session while A runs");
    assert_eq!(
        snapshot.session.as_ref().map(|session| session.id),
        Some(created.session.id)
    );
    assert!(!snapshot.busy);
    assert_eq!(snapshot.running_session_id, Some(session_a.id));
    assert_eq!(snapshot.running_session_ids, vec![session_a.id.to_string()]);
    assert!(snapshot.messages.is_empty());
    assert!(
        snapshot
            .sessions
            .iter()
            .any(|session| session.id == session_a.id),
        "the running session stays in the workspace list"
    );
    let (display_ws, running_ws, background_bridge, _, _) = runtime.runtime_slots_debug().await;
    assert_eq!(
        display_ws, running_ws,
        "display runtime and A's turn runtime are both in this workspace"
    );
    assert!(
        background_bridge,
        "A's own turn runtime/bridge stays alive while the new session is displayed"
    );
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, .. } if *session_id == session_a.id
        )),
        "new_session must not cancel the running turn"
    );

    // A's turn completes hidden: no auto-jump, running state cleared, and the
    // new session is usable for a send.
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(created.session.id),
        "no auto-jump after the hidden finish"
    );
    assert!(idle.messages.is_empty());

    runtime
        .send_prompt("follow up in the new session")
        .await
        .expect("send in the new session works after the hidden finish");
    let n_finished = wait_for_turn_finished(&sink, created.session.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        n_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let n_idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(assistant_prose(&n_idle.messages), "N follow-up answer");
    assert!(has_user_text(
        &n_idle.messages,
        "follow up in the new session"
    ));

    let returned = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A");
    assert_eq!(assistant_prose(&returned.messages), "A final answer");
    assert!(has_user_text(
        &returned.messages,
        "run the slow command in A"
    ));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T64: permission and question prompts raised by the background turn in
/// workspace one stay answerable while a workspace-two session is displayed:
/// `reply_permission` targets the **running runtime's** permission engine,
/// the question broker is global, the hidden turn resumes/finishes without
/// touching the viewed workspace, and returning shows the full transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_workspace_permission_and_question_stay_answerable_while_viewing_another_workspace() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 0.6")),
        ScriptedTurn::new(write_tool_turn("cross-perm.txt", "cross ok\n")),
        ScriptedTurn::new(question_tool_turn("toolu_q_cross", &two_question_args())),
        ScriptedTurn::new(text_turn("Cross-workspace permission and question done")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let question_sink = Arc::new(RecordingQuestionSink::default());
    let broker = Arc::new(QuestionBroker::new(question_sink.clone()));
    let (runtime, sink) = start_runtime_with_questions(&fixture, Arc::clone(&broker)).await;

    let other_workspace = fixture.add_workspace("workspace-other");
    runtime
        .open_workspace(&other_workspace.to_string_lossy())
        .await
        .expect("open other workspace");
    let session_c = runtime.new_session().await.expect("session C").session;
    let original = runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("back to original workspace");
    let original_workspace = original.workspace_path.clone();
    let session_a = runtime.new_session().await.expect("session A").session;

    runtime
        .send_prompt("run a tool, ask for permission, then ask me a question")
        .await
        .expect("prompt accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    // View another workspace while A's turn continues.
    let viewed = runtime
        .open_session_anywhere(&session_c.id.to_string())
        .await
        .expect("view workspace two while A runs");
    let workspace_two = viewed.workspace_path.clone();
    assert!(workspace_two.ends_with("workspace-other"));
    assert_eq!(
        viewed.session.as_ref().map(|session| session.id),
        Some(session_c.id)
    );
    assert!(!viewed.busy, "viewed C is idle while A runs");
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);

    // Permission prompt from the hidden running runtime.
    let requested = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { .. }),
        EVENT_TIMEOUT,
    )
    .await
    .expect("permission_requested event");
    let request = match requested {
        AgentEvent::PermissionRequested { request } => request,
        other => panic!("unexpected event: {other:?}"),
    };
    assert_eq!(request.session_id, session_a.id);
    assert_eq!(request.action, PermissionAction::Edit);
    assert!(!fixture.workspace.join("cross-perm.txt").exists());
    assert_eq!(
        runtime.pending_permissions().await.len(),
        1,
        "the host mirrors the hidden runtime's pending permission"
    );
    let snapshot = runtime
        .bootstrap()
        .await
        .expect("bootstrap while permission pending");
    assert_eq!(snapshot.workspace_path, workspace_two);
    assert!(!snapshot.busy);
    assert_eq!(snapshot.running_session_id, Some(session_a.id));
    assert_eq!(snapshot.running_session_ids, vec![session_a.id.to_string()]);

    // `reply_permission` must reach the background runtime's engine.
    let delivered = runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply_permission for the background runtime");
    assert!(
        delivered,
        "the hidden runtime's permission request was answered"
    );

    // Question prompt from the hidden running runtime while C is displayed.
    let pending = wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;
    assert_eq!(pending[0].session_id, session_a.id);
    let snapshot_q = runtime
        .bootstrap()
        .await
        .expect("bootstrap while question pending");
    assert_eq!(snapshot_q.workspace_path, workspace_two);
    assert_eq!(
        snapshot_q.session.as_ref().map(|session| session.id),
        Some(session_c.id)
    );
    let resolved = runtime
        .answer_question(&pending[0].id.to_string(), &two_question_answers())
        .await
        .expect("question answer accepted while viewing another workspace");
    assert_eq!(resolved.status, QuestionResolution::Answered);

    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert_eq!(idle.workspace_path, workspace_two);
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_c.id)
    );
    assert!(
        idle.messages.is_empty(),
        "nothing from workspace one lands in C"
    );
    assert!(runtime.pending_questions().is_empty());
    assert!(runtime.pending_permissions().await.is_empty());
    // The allowed write tool executed inside workspace one (the background
    // runtime's workspace), not the displayed workspace two.
    assert_eq!(fixture.read_workspace_file("cross-perm.txt"), "cross ok\n");
    assert!(!other_workspace.join("cross-perm.txt").exists());
    let events = sink.events();
    assert!(
        event_index(&events, |event| matches!(
            event,
            AgentEvent::ToolCallCompleted { name, output, .. }
                if name == "question" && output.contains("Svelte")
        ))
        .is_some(),
        "the answered question tool completed with the chosen labels"
    );

    let returned = runtime
        .open_session_anywhere(&session_a.id.to_string())
        .await
        .expect("return to A's workspace");
    assert_eq!(returned.workspace_path, original_workspace);
    assert_eq!(
        returned.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert_eq!(
        assistant_prose(&returned.messages),
        "Cross-workspace permission and question done"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T64: Stop/`cancel_turn` while viewing another workspace targets the
/// background running runtime, leaves the displayed workspace untouched, and
/// the displayed workspace's session still sends afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_turn_while_viewing_another_workspace_stops_the_background_turn() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 2")),
        ScriptedTurn::new(text_turn("C after hidden cancel")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    let other_workspace = fixture.add_workspace("workspace-other");
    runtime
        .open_workspace(&other_workspace.to_string_lossy())
        .await
        .expect("open other workspace");
    let session_c = runtime.new_session().await.expect("session C").session;
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("back to original workspace");
    let session_a = runtime.new_session().await.expect("session A").session;
    runtime
        .send_prompt("stop this across workspaces")
        .await
        .expect("prompt accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;
    let viewed = runtime
        .open_session_anywhere(&session_c.id.to_string())
        .await
        .expect("view other workspace while A runs");
    let workspace_two = viewed.workspace_path.clone();
    assert!(!viewed.busy);
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);

    // T70: Stop targets the displayed session only. C is idle, so cancel is a
    // no-op and A keeps running in its background runtime.
    assert!(
        !runtime
            .cancel_turn()
            .await
            .expect("cancel from displayed C is a no-op"),
        "Stop targets the displayed session; C is idle"
    );
    assert!(
        runtime
            .running_turns_debug()
            .await
            .iter()
            .any(|(id, ..)| *id == session_a.id),
        "A keeps running after Stop from C"
    );
    // Switch to A and stop its own turn.
    let back = runtime
        .open_session_anywhere(&session_a.id.to_string())
        .await
        .expect("switch to A to stop it");
    assert!(back.busy);
    assert!(
        runtime.cancel_turn().await.expect("cancel in A"),
        "Stop targets A's running turn"
    );
    let cancelled = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        cancelled,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    // Return to C: still displayed, idle, empty, and usable.
    let idle = runtime
        .open_session_anywhere(&session_c.id.to_string())
        .await
        .expect("back to C");
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert!(idle.running_session_ids.is_empty());
    assert_eq!(idle.workspace_path, workspace_two);
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_c.id)
    );
    assert!(idle.messages.is_empty(), "cancelling A never touches C");
    let (_, running_ws_after, background_bridge_after, _, _) = runtime.runtime_slots_debug().await;
    assert_eq!(running_ws_after, None);
    assert!(!background_bridge_after);

    runtime
        .send_prompt("send in C after hidden cancel")
        .await
        .expect("send in the displayed workspace after hidden cancel");
    let c_finished = wait_for_turn_finished(&sink, session_c.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        c_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let c_idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(assistant_prose(&c_idle.messages), "C after hidden cancel");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T64: shutdown cancels and joins the background running turn while another
/// workspace is displayed and shuts both runtimes down cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_while_viewing_another_workspace_cancels_the_background_turn() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("never delivered"),
        Duration::from_secs(5),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    let other_workspace = fixture.add_workspace("workspace-other");
    runtime
        .open_workspace(&other_workspace.to_string_lossy())
        .await
        .expect("open other workspace");
    let session_c = runtime.new_session().await.expect("session C").session;
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("back to original workspace");
    let session_a = runtime.new_session().await.expect("session A").session;
    runtime
        .send_prompt("shut down while hidden across workspaces")
        .await
        .expect("prompt accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    let viewed = runtime
        .open_session_anywhere(&session_c.id.to_string())
        .await
        .expect("view other workspace");
    assert!(!viewed.busy);
    assert_eq!(viewed.running_session_id, Some(session_a.id));
    assert_eq!(viewed.running_session_ids, vec![session_a.id.to_string()]);
    let (_, running_ws, background_bridge, _, _) = runtime.runtime_slots_debug().await;
    assert!(running_ws.is_some());
    assert!(background_bridge);

    tokio::time::timeout(Duration::from_secs(8), runtime.shutdown())
        .await
        .expect("shutdown cancels the hidden background turn without waiting for the 5s provider");
    let error = runtime.bootstrap().await.expect_err("runtime shut down");
    assert!(error.contains("shut down"), "{error}");
    let prompt_error = runtime
        .send_prompt("anything")
        .await
        .expect_err("runtime shut down");
    assert!(prompt_error.contains("shut down"), "{prompt_error}");

    provider.shutdown().await;
}

/// T64 IPC wire: view a session recorded on another model while a turn runs
/// (`load_session` busy + `model_id` = the target's model), create a new
/// session while busy in the displayed workspace, open another workspace's
/// session while busy (`open_session_anywhere` no longer refuses), create a
/// new session there, answer the background runtime's permission over IPC,
/// let the hidden turn finish without auto-jump, send in the displayed new
/// session, and return to the original workspace's full persisted transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t64_any_session_ipc_wire_different_model_new_session_and_cross_workspace() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("t64-ipc.txt", "t64 ipc\n")),
        ScriptedTurn::new(text_turn("T64 A done.")),
        ScriptedTurn::new(text_turn("T64 N2 done.")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let second_workspace = fixture.add_workspace("workspace-two");
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let listener_captured = Arc::clone(&captured);
    app.listen(crate::AGENT_EVENT_NAME, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match listener_captured.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Pre-create a session in the second workspace through the real runtime.
    runtime
        .open_workspace(&second_workspace.to_string_lossy())
        .await
        .expect("open second workspace");
    let session_c = runtime
        .new_session()
        .await
        .expect("session C")
        .session
        .id
        .to_string();
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("back to original workspace");

    // IPC dance: A stays on TEST_MODEL, B is recorded on CHEAP_MODEL, and the
    // runtime ends on TEST_MODEL.
    let session_a = invoke_ipc(&webview, "new_session", json!({})).expect("new_session A IPC ok")
        ["session"]["id"]
        .as_str()
        .expect("A id")
        .to_owned();
    invoke_ipc(&webview, "set_model", json!({"modelId": CHEAP_MODEL})).expect("set_model cheap");
    let session_b = invoke_ipc(&webview, "new_session", json!({})).expect("new_session B IPC ok")
        ["session"]["id"]
        .as_str()
        .expect("B id")
        .to_owned();
    let loaded_a = invoke_ipc(&webview, "load_session", json!({"sessionId": session_a}))
        .expect("load_session A on cheap runtime");
    assert_eq!(loaded_a["model_id"], CHEAP_MODEL);
    invoke_ipc(&webview, "set_model", json!({"modelId": TEST_MODEL})).expect("set_model test");
    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap IPC ok");
    let original_workspace = boot["workspace_path"].clone();
    assert_eq!(boot["model_id"], TEST_MODEL);
    assert_eq!(boot["session"]["id"], session_a.as_str());
    let listed = invoke_ipc(&webview, "list_sessions", json!({})).expect("list_sessions IPC ok");
    let listed = listed.as_array().expect("sessions array");
    assert_eq!(
        listed
            .iter()
            .find(|session| session["id"] == session_a.as_str())
            .map(|session| session["model_id"].clone()),
        Some(json!(TEST_MODEL))
    );
    assert_eq!(
        listed
            .iter()
            .find(|session| session["id"] == session_b.as_str())
            .map(|session| session["model_id"].clone()),
        Some(json!(CHEAP_MODEL))
    );

    // Start A's turn: the write tool blocks on the permission prompt.
    let sent = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "write t64-ipc.txt"}),
    )
    .expect("send_prompt IPC ok");
    assert_eq!(sent["session_id"], session_a.as_str());
    let requested = wait_for_captured_event(
        &captured,
        |event| {
            event["type"] == "permission_requested"
                && event["request"]["session_id"] == session_a.as_str()
        },
        EVENT_TIMEOUT,
    )
    .await;
    let request_id = requested["request"]["id"]
        .as_str()
        .expect("permission request id")
        .to_owned();
    assert!(!fixture.workspace.join("t64-ipc.txt").exists());

    // View B (another model) while A runs: allowed over IPC, busy + running id
    // reported, B's effective model returned.
    let viewed_b = invoke_ipc(&webview, "load_session", json!({"sessionId": session_b}))
        .expect("load_session B (another model) while busy IPC ok");
    assert_eq!(viewed_b["session"]["id"], session_b.as_str());
    assert_eq!(viewed_b["model_id"], CHEAP_MODEL);
    assert_eq!(viewed_b["busy"], false);
    assert_eq!(viewed_b["running_session_id"], session_a.as_str());
    assert_eq!(viewed_b["running_session_ids"], json!([session_a]));
    assert_eq!(viewed_b["messages"], json!([]));
    let boot_b = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap viewing B");
    assert_eq!(boot_b["workspace_path"], original_workspace);
    assert_eq!(boot_b["model_id"], CHEAP_MODEL);
    assert_eq!(boot_b["session"]["id"], session_b.as_str());
    assert_eq!(boot_b["busy"], false);
    assert_eq!(boot_b["running_session_id"], session_a.as_str());
    assert_eq!(boot_b["running_session_ids"], json!([session_a]));

    // New session while busy: created + displayed in the same workspace on the
    // displayed runtime; the running turn stays A.
    let created =
        invoke_ipc(&webview, "new_session", json!({})).expect("new_session while busy IPC ok");
    let session_n = created["session"]["id"]
        .as_str()
        .expect("new session id")
        .to_owned();
    assert_ne!(session_n, session_a);
    assert_ne!(session_n, session_b);
    assert_eq!(created["busy"], false);
    assert_eq!(created["running_session_id"], session_a.as_str());
    assert_eq!(created["running_session_ids"], json!([session_a]));
    assert_eq!(created["model_id"], CHEAP_MODEL);
    assert_eq!(created["messages"], json!([]));
    let boot_n = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap new session");
    assert_eq!(boot_n["session"]["id"], session_n.as_str());
    assert_eq!(boot_n["busy"], false);
    assert_eq!(boot_n["running_session_id"], session_a.as_str());
    assert_eq!(boot_n["running_session_ids"], json!([session_a]));
    let boot_n_ids: Vec<&str> = boot_n["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .filter_map(|session| session["id"].as_str())
        .collect();
    assert!(boot_n_ids.contains(&session_a.as_str()));
    assert!(boot_n_ids.contains(&session_b.as_str()));
    assert!(boot_n_ids.contains(&session_n.as_str()));

    // Cross-workspace open while busy: workspace two's C is displayed; A's
    // turn is still running in the background runtime.
    let opened_c = invoke_ipc(
        &webview,
        "open_session_anywhere",
        json!({"sessionId": session_c}),
    )
    .expect("open_session_anywhere across workspaces while busy IPC ok");
    assert!(opened_c["workspace_path"]
        .as_str()
        .unwrap_or_default()
        .ends_with("workspace-two"));
    assert_eq!(opened_c["session"]["id"], session_c.as_str());
    assert_eq!(opened_c["busy"], false);
    assert_eq!(opened_c["running_session_id"], session_a.as_str());
    assert_eq!(opened_c["running_session_ids"], json!([session_a]));
    assert_eq!(opened_c["messages"], json!([]));

    // New session in the displayed workspace two while A still runs.
    let created_b = invoke_ipc(&webview, "new_session", json!({}))
        .expect("new_session in other workspace while busy IPC ok");
    let session_n2 = created_b["session"]["id"]
        .as_str()
        .expect("new workspace-two session id")
        .to_owned();
    assert_eq!(created_b["busy"], false);
    assert_eq!(created_b["running_session_id"], session_a.as_str());
    assert_eq!(created_b["running_session_ids"], json!([session_a]));
    assert_eq!(created_b["messages"], json!([]));
    let boot_n2 = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap N2");
    assert!(boot_n2["workspace_path"]
        .as_str()
        .unwrap_or_default()
        .ends_with("workspace-two"));
    assert_eq!(boot_n2["session"]["id"], session_n2.as_str());
    assert_eq!(boot_n2["busy"], false);
    assert_eq!(boot_n2["running_session_id"], session_a.as_str());
    assert_eq!(boot_n2["running_session_ids"], json!([session_a]));
    let boot_n2_ids: Vec<&str> = boot_n2["sessions"]
        .as_array()
        .expect("sessions")
        .iter()
        .filter_map(|session| session["id"].as_str())
        .collect();
    assert!(boot_n2_ids.contains(&session_c.as_str()));
    assert!(boot_n2_ids.contains(&session_n2.as_str()));
    assert!(!boot_n2_ids.contains(&session_a.as_str()));

    // T70: the displayed new session is idle, so a steer is refused
    // per-session; its send is allowed concurrently (covered by the T70 IPC
    // tests; this scripted provider's remaining turn is kept for the
    // post-finish send below).
    let steer_refused = invoke_ipc(&webview, "steer_prompt", json!({"prompt": "wrong thread"}))
        .expect_err("steer from the displayed idle session must reject");
    assert_eq!(
        steer_refused.as_str(),
        Some("No turn is running in this session.")
    );

    // The hidden background runtime's permission is answerable over IPC.
    let replied = invoke_ipc(
        &webview,
        "reply_permission",
        json!({"requestId": request_id, "decision": "allow"}),
    )
    .expect("reply_permission for the background runtime IPC ok");
    assert_eq!(replied, json!(true));
    let finished_a = wait_for_captured_event(
        &captured,
        |event| {
            event["type"] == "turn_finished"
                && event["session_id"] == session_a.as_str()
                && event["reason"] == "completed"
        },
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(finished_a["steps"], 2);
    assert_eq!(fixture.read_workspace_file("t64-ipc.txt"), "t64 ipc\n");

    // Background finish: no auto-jump, displayed workspace-two new session
    // stays empty, running identity cleared.
    let idle = wait_for_ipc_idle(&webview).await;
    assert!(idle["workspace_path"]
        .as_str()
        .unwrap_or_default()
        .ends_with("workspace-two"));
    assert_eq!(idle["session"]["id"], session_n2.as_str());
    assert_eq!(idle["busy"], false);
    assert!(idle["running_session_id"].is_null());
    assert_eq!(idle["messages"], json!([]));

    // The new workspace-two session is usable immediately after the hidden
    // finish (display runtime + runner already installed).
    let sent_n2 = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "follow up in N2"}),
    )
    .expect("send in the new workspace-two session IPC ok");
    assert_eq!(sent_n2["session_id"], session_n2.as_str());
    wait_for_captured_event(
        &captured,
        |event| {
            event["type"] == "turn_finished"
                && event["session_id"] == session_n2.as_str()
                && event["reason"] == "completed"
        },
        EVENT_TIMEOUT,
    )
    .await;
    let n2_idle = wait_for_ipc_idle(&webview).await;
    assert_eq!(n2_idle["session"]["id"], session_n2.as_str());
    let n2_messages = n2_idle["messages"].as_array().expect("messages array");
    assert!(n2_messages.iter().any(|message| {
        message["role"] == "assistant"
            && message["parts"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["text"] == "T64 N2 done."))
    }));

    // Return to A's workspace over IPC: A's recorded model is reconciled back
    // to TEST_MODEL and the full persisted transcript is there.
    let returned = invoke_ipc(
        &webview,
        "open_session_anywhere",
        json!({"sessionId": session_a}),
    )
    .expect("open_session_anywhere A after finish IPC ok");
    assert_eq!(returned["workspace_path"], original_workspace);
    assert_eq!(returned["session"]["id"], session_a.as_str());
    assert_eq!(returned["model_id"], TEST_MODEL);
    assert_eq!(returned["busy"], false);
    assert!(returned["running_session_id"].is_null());
    let returned_messages = returned["messages"].as_array().expect("messages array");
    assert!(returned_messages.iter().any(|message| {
        message["role"] == "user" && message["parts"][0]["text"] == "write t64-ipc.txt"
    }));
    assert!(returned_messages.iter().any(|message| {
        message["role"] == "assistant"
            && message["parts"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["text"] == "T64 A done."))
    }));

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T70: true concurrent turns across sessions (per-session turn registry)
// ---------------------------------------------------------------------------

/// T70: two sessions in the same workspace run turns at the same time. Both
/// are in the registry before either finishes, switching the display among
/// them keeps both alive (busy follows the displayed session), and each
/// transcript gets only its own prompt + answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_turns_in_two_sessions_overlap_and_both_persist() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("A concurrent answer"), Duration::from_millis(700)),
        ScriptedTurn::delayed(text_turn("B concurrent answer"), Duration::from_millis(500)),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;

    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    let accepted_a = runtime
        .send_prompt("slow prompt A")
        .await
        .expect("A turn accepted");
    assert_eq!(accepted_a.session_id, session_a.id);
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    // Switch to B (A keeps running) and start B's turn while A is in flight.
    let viewed_b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    assert!(!viewed_b.busy);
    assert_eq!(viewed_b.running_session_ids, vec![session_a.id.to_string()]);
    let accepted_b = runtime
        .send_prompt("slow prompt B")
        .await
        .expect("B turn accepted while A runs");
    assert_eq!(accepted_b.session_id, session_b.id);
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;

    // Both requests are in flight before either turn finished (true overlap).
    assert!(
        !sink
            .events()
            .iter()
            .any(|event| matches!(event, AgentEvent::TurnFinished { .. })),
        "neither turn finished while both provider requests were in flight"
    );
    let running = runtime.running_turns_debug().await;
    assert_eq!(running.len(), 2, "two concurrent turns: {running:?}");
    assert!(running.iter().any(|(id, ..)| *id == session_a.id));
    assert!(running.iter().any(|(id, ..)| *id == session_b.id));

    // Displayed B is busy; switching to A also reports busy; both ids listed.
    let snapshot_b = runtime.bootstrap().await.expect("bootstrap while both run");
    assert!(snapshot_b.busy, "displayed B owns a running turn");
    assert_eq!(
        snapshot_b.session.as_ref().map(|session| session.id),
        Some(session_b.id)
    );
    let mut ids = snapshot_b.running_session_ids.clone();
    ids.sort();
    let mut expected = vec![session_a.id.to_string(), session_b.id.to_string()];
    expected.sort();
    assert_eq!(ids, expected);
    let viewed_a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("switch to A");
    assert!(viewed_a.busy, "displayed A owns a running turn");
    assert_eq!(viewed_a.session.id, session_a.id);
    let snapshot_a = runtime.bootstrap().await.expect("bootstrap on A");
    assert!(snapshot_a.busy);
    assert!(!snapshot_a.running_session_ids.is_empty());

    // Both complete without cancelling each other.
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert!(idle.running_session_ids.is_empty());
    assert!(runtime.running_turns_debug().await.is_empty());

    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert!(!a.busy);
    assert_eq!(assistant_prose(&a.messages), "A concurrent answer");
    assert!(has_user_text(&a.messages, "slow prompt A"));
    assert!(!has_user_text(&a.messages, "slow prompt B"));
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert_eq!(assistant_prose(&b.messages), "B concurrent answer");
    assert!(has_user_text(&b.messages, "slow prompt B"));
    assert!(!has_user_text(&b.messages, "slow prompt A"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T70: four turns may run at once; a fifth send is refused with the clean cap
/// error, a send in a session that already owns a turn is refused, Stop is a
/// no-op from an idle displayed session, and after cancelling one turn a new
/// turn can start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_cap_refuses_fifth_turn_and_same_session_send_is_refused() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("A capped answer"), Duration::from_millis(1800)),
        ScriptedTurn::delayed(text_turn("B capped answer"), Duration::from_millis(1800)),
        ScriptedTurn::delayed(text_turn("C capped answer"), Duration::from_millis(1800)),
        ScriptedTurn::delayed(text_turn("D capped answer"), Duration::from_millis(1800)),
        ScriptedTurn::delayed(
            text_turn("E after a slot frees"),
            Duration::from_millis(400),
        ),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    let session_c = runtime.new_session().await.expect("C").session;
    let session_d = runtime.new_session().await.expect("D").session;
    let session_e = runtime.new_session().await.expect("E").session;

    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime.send_prompt("turn A").await.expect("A accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    // Same-session send while A is running is refused (the UI steers/queues).
    let same_session = runtime
        .send_prompt("second in A")
        .await
        .expect_err("a second turn in the same session is refused");
    assert!(
        same_session.contains("a turn is already running in this session"),
        "{same_session}"
    );

    for (session, prompt, count) in [
        (&session_b, "turn B", 2usize),
        (&session_c, "turn C", 3usize),
        (&session_d, "turn D", 4usize),
    ] {
        runtime
            .load_session(&session.id.to_string())
            .await
            .expect("display next");
        runtime
            .send_prompt(prompt)
            .await
            .expect("accepted below cap");
        wait_for_requests(&provider, count, EVENT_TIMEOUT).await;
    }
    let running = runtime.running_turns_debug().await;
    assert_eq!(running.len(), 4, "four turns active: {running:?}");

    // Fifth concurrent turn is refused cleanly; no provider request is made.
    runtime
        .load_session(&session_e.id.to_string())
        .await
        .expect("display E");
    let capped = runtime
        .send_prompt("turn E too early")
        .await
        .expect_err("fifth concurrent turn must hit the cap");
    assert_eq!(
        capped,
        "Too many turns are running (max 4). Finish or stop one first."
    );
    assert_eq!(
        provider.request_count(),
        4,
        "the capped send never reached the provider"
    );
    // Displayed E is idle: Stop is a no-op and a steer is refused per-session
    // even while four other sessions run.
    assert!(!runtime.cancel_turn().await.expect("idle Stop is a no-op"));
    let steer_error = runtime
        .steer_prompt("nothing running here")
        .await
        .expect_err("steer from the idle displayed session is refused");
    assert_eq!(steer_error, "No turn is running in this session.");

    // Stop A (switch to it first); B/C/D keep running and a slot frees up.
    let back_a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("back to A");
    assert!(back_a.busy);
    assert!(runtime.cancel_turn().await.expect("Stop A"));
    let cancelled_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        cancelled_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    let remaining: Vec<Uuid> = runtime
        .running_turns_debug()
        .await
        .into_iter()
        .map(|(id, ..)| id)
        .collect();
    assert_eq!(remaining.len(), 3);
    for id in [session_b.id, session_c.id, session_d.id] {
        assert!(
            remaining.contains(&id),
            "other concurrent turns unaffected by Stop A"
        );
    }

    // E can now start its turn while B/C/D still run; all complete.
    runtime
        .load_session(&session_e.id.to_string())
        .await
        .expect("display E");
    runtime
        .send_prompt("turn E after the slot freed")
        .await
        .expect("E accepted after a slot freed");
    let finished_e = wait_for_turn_finished(&sink, session_e.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_e,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(idle.running_session_ids.is_empty());
    let e = runtime
        .load_session(&session_e.id.to_string())
        .await
        .expect("load E");
    assert_eq!(assistant_prose(&e.messages), "E after a slot frees");
    for (session, answer) in [
        (&session_b, "B capped answer"),
        (&session_c, "C capped answer"),
        (&session_d, "D capped answer"),
    ] {
        let detail = runtime
            .load_session(&session.id.to_string())
            .await
            .expect("load finished session");
        assert_eq!(assistant_prose(&detail.messages), answer);
        assert!(!detail.busy);
    }

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T70: Stop targets the displayed session's turn only. A's Stop cancels A
/// while B keeps running to completion; its transcript is unaffected by A.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_displayed_turn_leaves_concurrent_turn_running() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("A never finishes"), Duration::from_secs(5)),
        ScriptedTurn::delayed(
            text_turn("B independent answer"),
            Duration::from_millis(700),
        ),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime.send_prompt("long A").await.expect("A accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;
    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    runtime.send_prompt("shorter B").await.expect("B accepted");
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;

    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A again");
    assert!(runtime.bootstrap().await.expect("bootstrap A").busy);
    assert!(runtime.cancel_turn().await.expect("Stop A"));
    let cancelled_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        cancelled_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    let running_after_stop = runtime.running_turns_debug().await;
    assert_eq!(running_after_stop.len(), 1);
    assert_eq!(
        running_after_stop[0].0, session_b.id,
        "B keeps running after A's Stop"
    );

    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(idle.running_session_ids.is_empty());
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert_eq!(assistant_prose(&b.messages), "B independent answer");
    assert!(has_user_text(&b.messages, "shorter B"));
    assert!(!has_user_text(&b.messages, "long A"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T70: steer targets only the displayed session's running turn while another
/// turn runs concurrently; the steered prompt lands in A, never in B.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_targets_only_the_displayed_turn_while_another_turn_runs() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 0.7")),
        ScriptedTurn::new(text_turn("B unaffected answer")),
        ScriptedTurn::new(text_turn("A steered answer")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("slow tool in A")
        .await
        .expect("A accepted");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    runtime.send_prompt("quick B").await.expect("B accepted");
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;

    // Display A again and steer it while B's turn may still be running.
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("back to A");
    assert!(runtime.bootstrap().await.expect("bootstrap A").busy);
    let receipt = runtime
        .steer_prompt("steer this A turn only")
        .await
        .expect("steer A");
    assert_eq!(receipt.session_id, session_a.id);
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(idle.running_session_ids.is_empty());

    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert_eq!(assistant_prose(&a.messages), "A steered answer");
    assert!(has_user_text(&a.messages, "steer this A turn only"));
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert_eq!(assistant_prose(&b.messages), "B unaffected answer");
    assert!(!has_user_text(&b.messages, "steer this A turn only"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T70: two concurrent sessions each request a permission; both prompts are
/// pending at once, answering by request id routes to the right runtime/engine
/// regardless of which session is displayed, and each turn writes only its file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_permission_prompts_are_answered_by_id_across_sessions() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("perm-a.txt", "from A\n")),
        ScriptedTurn::new(write_tool_turn("perm-b.txt", "from B\n")),
        // B's continuation request is awaited before A is answered, so B gets
        // script 3 and A gets script 4 deterministically.
        ScriptedTurn::new(text_turn("B permission answer done")),
        ScriptedTurn::new(text_turn("A permission answer done")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("write perm-a.txt")
        .await
        .expect("A accepted");
    let req_a = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { request } if request.session_id == session_a.id),
        EVENT_TIMEOUT,
    )
    .await
    .and_then(|event| match event {
        AgentEvent::PermissionRequested { request } => Some(request),
        _ => None,
    })
    .expect("permission request A");
    assert!(!fixture.workspace.join("perm-a.txt").exists());

    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    runtime
        .send_prompt("write perm-b.txt")
        .await
        .expect("B accepted while A waits on permission");
    let req_b = wait_for_event(
        &sink,
        |event| matches!(event, AgentEvent::PermissionRequested { request } if request.session_id == session_b.id),
        EVENT_TIMEOUT,
    )
    .await
    .and_then(|event| match event {
        AgentEvent::PermissionRequested { request } => Some(request),
        _ => None,
    })
    .expect("permission request B");
    assert_ne!(req_a.id, req_b.id);
    assert_eq!(
        runtime.pending_permissions().await.len(),
        2,
        "both concurrent permission prompts are pending"
    );
    assert!(!fixture.workspace.join("perm-a.txt").exists());
    assert!(!fixture.workspace.join("perm-b.txt").exists());

    // Answer B's prompt first while B is displayed; A's prompt stays pending.
    assert!(runtime
        .reply_permission(&req_b.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply to B permission"));
    // The resolution event is forwarded asynchronously; wait for A's prompt to
    // remain the only pending one.
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        if runtime.pending_permissions().await.len() == 1 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "answering B leaves A's prompt pending"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // B's continuation request reaches the provider first; wait for it so the
    // scripted reply order stays deterministic, then switch to A and answer its
    // prompt by id.
    wait_for_requests(&provider, 3, EVENT_TIMEOUT).await;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    assert!(runtime
        .reply_permission(&req_a.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("reply to A permission"));
    let deadline = Instant::now() + EVENT_TIMEOUT;
    while !runtime.pending_permissions().await.is_empty() {
        assert!(
            Instant::now() < deadline,
            "both permission prompts resolved"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(fixture.read_workspace_file("perm-a.txt"), "from A\n");
    assert_eq!(fixture.read_workspace_file("perm-b.txt"), "from B\n");
    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert_eq!(assistant_prose(&a.messages), "A permission answer done");
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert_eq!(assistant_prose(&b.messages), "B permission answer done");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T70: two concurrent sessions each show a question; both pending question
/// entries are returned together, answers/skips by id route to the right turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_question_prompts_are_answered_by_id_across_sessions() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(question_tool_turn(
            "toolu_q_concurrent_a",
            &two_question_args(),
        )),
        ScriptedTurn::new(question_tool_turn(
            "toolu_q_concurrent_b",
            &two_question_args(),
        )),
        ScriptedTurn::new(text_turn("B question answer done")),
        ScriptedTurn::new(text_turn("A question answer done")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("ask a question A")
        .await
        .expect("A accepted");
    wait_for_pending_questions(&runtime, 1, EVENT_TIMEOUT).await;

    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    runtime
        .send_prompt("ask a question B")
        .await
        .expect("B accepted while A waits on a question");
    let pending = wait_for_pending_questions(&runtime, 2, EVENT_TIMEOUT).await;
    assert_eq!(pending.len(), 2, "both concurrent questions are pending");
    let q_a = pending
        .iter()
        .find(|q| q.session_id == session_a.id)
        .expect("A question");
    let q_b = pending
        .iter()
        .find(|q| q.session_id == session_b.id)
        .expect("B question");
    assert_ne!(q_a.id, q_b.id);

    // Answer B first (displayed B); A's question stays pending.
    let resolved_b = runtime
        .answer_question(&q_b.id.to_string(), &two_question_answers())
        .await
        .expect("answer B question");
    assert_eq!(resolved_b.status, QuestionResolution::Answered);
    let remaining = runtime.pending_questions();
    assert_eq!(remaining.len(), 1, "B's answer leaves A's question pending");
    assert_eq!(remaining[0].id, q_a.id);

    // Answer A while A is displayed; B's continuation request has reached the
    // provider first, keeping the scripted reply order deterministic.
    wait_for_requests(&provider, 3, EVENT_TIMEOUT).await;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    let resolved_a = runtime
        .answer_question(&q_a.id.to_string(), &two_question_answers())
        .await
        .expect("answer A question");
    assert_eq!(resolved_a.status, QuestionResolution::Answered);
    assert!(runtime.pending_questions().is_empty());

    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    if !matches!(
        finished_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ) {
        let errors: Vec<String> = sink
            .events()
            .iter()
            .filter_map(|event| match event {
                AgentEvent::Error {
                    session_id,
                    message,
                    ..
                } if *session_id == Some(session_a.id) => Some(message.clone()),
                _ => None,
            })
            .collect();
        panic!(
            "A finish: {finished_a:?}; errors: {errors:?}; requests: {}",
            provider.request_count()
        );
    }
    assert!(
        matches!(
            finished_b,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Completed,
                ..
            }
        ),
        "B finish: {finished_b:?}"
    );
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert_eq!(assistant_prose(&a.messages), "A question answer done");
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert_eq!(assistant_prose(&b.messages), "B question answer done");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T70: `send_prompt_to_session` starts a turn in an explicit (possibly hidden)
/// idle session without switching the display — the backend behind per-session
/// queue auto-drain. The displayed session's own running turn continues
/// concurrently; targeting a running session is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_prompt_to_hidden_session_runs_concurrently_without_switching_display() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("A displayed answer"), Duration::from_millis(800)),
        ScriptedTurn::delayed(
            text_turn("B hidden drained answer"),
            Duration::from_millis(300),
        ),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("A displayed prompt")
        .await
        .expect("A accepted");
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    let accepted = runtime
        .send_prompt_to_session(&session_b.id.to_string(), "B queued follow-up")
        .await
        .expect("hidden session send accepted");
    assert_eq!(accepted.session_id, session_b.id);
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;
    // Display is still A (busy); both turns are running.
    let snapshot = runtime.bootstrap().await.expect("bootstrap displayed A");
    assert_eq!(
        snapshot.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert!(snapshot.busy);
    let mut ids = snapshot.running_session_ids.clone();
    ids.sort();
    let mut expected = vec![session_a.id.to_string(), session_b.id.to_string()];
    expected.sort();
    assert_eq!(ids, expected);

    // A second hidden send to the same running session is refused.
    let duplicate = runtime
        .send_prompt_to_session(&session_b.id.to_string(), "too soon for B")
        .await
        .expect_err("a running target session is refused");
    assert_eq!(
        duplicate,
        "a turn is already running in this session; steer it or wait for it to finish"
    );

    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    // B's hidden finish does not change the displayed A session; A is still busy.
    let mid = runtime
        .bootstrap()
        .await
        .expect("bootstrap while A still runs");
    assert_eq!(
        mid.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert!(mid.busy);
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert!(idle.running_session_ids.is_empty());

    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load hidden B");
    assert_eq!(assistant_prose(&b.messages), "B hidden drained answer");
    assert!(has_user_text(&b.messages, "B queued follow-up"));
    assert!(!has_user_text(&b.messages, "A displayed prompt"));
    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert_eq!(assistant_prose(&a.messages), "A displayed answer");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T70 IPC wire: `running_session_ids` + per-displayed `busy`; an idle viewed
/// session sends concurrently while another session runs; `send_prompt_to_session`
/// starts a hidden session's turn without switching the display; all three
/// turns finish with their own persisted transcripts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn t70_concurrent_ipc_wire_running_session_ids_and_send_prompt_to_session() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(
            text_turn("IPC A concurrent answer"),
            Duration::from_millis(900),
        ),
        ScriptedTurn::delayed(text_turn("IPC C hidden answer"), Duration::from_millis(350)),
        ScriptedTurn::delayed(
            text_turn("IPC B displayed answer"),
            Duration::from_millis(350),
        ),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let listener_captured = Arc::clone(&captured);
    app.listen(crate::AGENT_EVENT_NAME, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match listener_captured.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let session_a = invoke_ipc(&webview, "new_session", json!({})).expect("new_session A IPC ok")
        ["session"]["id"]
        .as_str()
        .expect("A id")
        .to_owned();
    let session_b = invoke_ipc(&webview, "new_session", json!({})).expect("new_session B IPC ok")
        ["session"]["id"]
        .as_str()
        .expect("B id")
        .to_owned();
    let session_c = invoke_ipc(&webview, "new_session", json!({})).expect("new_session C IPC ok")
        ["session"]["id"]
        .as_str()
        .expect("C id")
        .to_owned();

    invoke_ipc(&webview, "load_session", json!({"sessionId": session_a}))
        .expect("load_session A IPC ok");
    let sent_a = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "IPC A slow prompt"}),
    )
    .expect("send_prompt A IPC ok");
    assert_eq!(sent_a["session_id"], session_a.as_str());
    wait_for_requests(&provider, 1, EVENT_TIMEOUT).await;

    // View B while A runs: per-displayed `busy=false`, A listed as running.
    let viewed_b = invoke_ipc(&webview, "load_session", json!({"sessionId": session_b}))
        .expect("load_session B while A runs IPC ok");
    assert_eq!(viewed_b["session"]["id"], session_b.as_str());
    assert_eq!(viewed_b["busy"], false);
    assert_eq!(viewed_b["running_session_id"], session_a.as_str());
    assert_eq!(viewed_b["running_session_ids"], json!([session_a]));

    // Start C's turn in the background without changing the displayed B.
    let hidden = invoke_ipc(
        &webview,
        "send_prompt_to_session",
        json!({"sessionId": session_c, "prompt": "IPC C hidden queued prompt"}),
    )
    .expect("send_prompt_to_session IPC ok");
    assert_eq!(hidden["session_id"], session_c.as_str());
    wait_for_requests(&provider, 2, EVENT_TIMEOUT).await;
    let both = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap two running");
    assert_eq!(both["session"]["id"], session_b.as_str());
    assert_eq!(both["busy"], false, "displayed B is still idle");
    let mut both_ids: Vec<String> = both["running_session_ids"]
        .as_array()
        .expect("running ids")
        .iter()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    both_ids.sort();
    let mut expected = vec![session_a.clone(), session_c.clone()];
    expected.sort();
    assert_eq!(both_ids, expected);

    // Sending in the displayed idle B is now accepted concurrently (3 turns).
    let sent_b = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "IPC B displayed prompt"}),
    )
    .expect("send_prompt B concurrently IPC ok");
    assert_eq!(sent_b["session_id"], session_b.as_str());
    wait_for_requests(&provider, 3, EVENT_TIMEOUT).await;
    let three = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap three running");
    assert_eq!(three["busy"], true, "displayed B owns a running turn");
    assert_eq!(three["running_session_id"], session_b.as_str());
    assert_eq!(
        three["running_session_ids"].as_array().expect("ids").len(),
        3
    );

    for session_id in [&session_a, &session_b, &session_c] {
        let finished = wait_for_captured_event(
            &captured,
            |event| {
                event["type"] == "turn_finished"
                    && event["session_id"] == session_id.as_str()
                    && event["reason"] == "completed"
            },
            EVENT_TIMEOUT,
        )
        .await;
        assert_eq!(finished["reason"], "completed");
    }
    let idle = wait_for_ipc_idle(&webview).await;
    assert_eq!(idle["session"]["id"], session_b.as_str());
    assert_eq!(idle["busy"], false);
    assert_eq!(idle["running_session_ids"], json!([]));

    let loaded_b = invoke_ipc(&webview, "load_session", json!({"sessionId": session_b}))
        .expect("load B transcript");
    let b_text = loaded_b["messages"]
        .as_array()
        .expect("B messages")
        .iter()
        .filter_map(|message| message["parts"].as_array())
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(b_text.contains("IPC B displayed answer"), "{b_text}");
    let loaded_c = invoke_ipc(&webview, "load_session", json!({"sessionId": session_c}))
        .expect("load C transcript");
    let c_text = loaded_c["messages"]
        .as_array()
        .expect("C messages")
        .iter()
        .filter_map(|message| message["parts"].as_array())
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(c_text.contains("IPC C hidden answer"), "{c_text}");
    let loaded_a = invoke_ipc(&webview, "load_session", json!({"sessionId": session_a}))
        .expect("load A transcript");
    let a_text = loaded_a["messages"]
        .as_array()
        .expect("A messages")
        .iter()
        .filter_map(|message| message["parts"].as_array())
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(a_text.contains("IPC A concurrent answer"), "{a_text}");

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T65: custom primary agents — picker state, per-chat persistence, runner
// ---------------------------------------------------------------------------

fn write_custom_agent(fixture: &WorkspaceFixture, name: &str, markdown: &str) {
    let dir = fixture.workspace.join(".opencode").join("agents");
    std::fs::create_dir_all(&dir).expect("create agents dir");
    std::fs::write(dir.join(format!("{name}.md")), markdown).expect("write custom agent");
}

fn request_system_text(body: &str) -> String {
    let value: Value = serde_json::from_str(body).expect("request body is JSON");
    match &value["system"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn request_temperature(body: &str) -> Option<f64> {
    let value: Value = serde_json::from_str(body).expect("request body is JSON");
    value["temperature"].as_f64()
}

fn request_subagent_description(body: &str) -> String {
    let value: Value = serde_json::from_str(body).expect("request body is JSON");
    value["tools"]
        .as_array()
        .and_then(|tools| tools.iter().find(|tool| tool["name"] == "subagent"))
        .and_then(|tool| tool["description"].as_str())
        .unwrap_or_default()
        .to_owned()
}

/// One assistant tool-use turn calling the built-in `subagent` tool with an
/// explicit custom agent name (T65).
fn named_subagent_tool_turn(agent: &str, prompt: &str) -> Vec<String> {
    let arguments =
        serde_json::to_string(&json!({"agent": agent, "prompt": prompt})).expect("subagent args");
    vec![
        message_start(),
        sse(
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {
                    "type": "tool_use",
                    "id": "toolu_desktop_subagent_named",
                    "name": "subagent",
                    "input": {},
                },
            }),
        ),
        sse(
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "input_json_delta", "partial_json": arguments},
            }),
        ),
        sse(
            "content_block_stop",
            json!({"type": "content_block_stop", "index": 0}),
        ),
        message_delta("tool_use", 22),
        message_stop(),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_runs_the_main_turn_with_override_prompt_tools_and_per_chat_agent() {
    let main_provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("BUILD_ANSWER"))]).await;
    let coach_provider = MockProvider::start(vec![ScriptedTurn::new(text_turn(
        "COACH_LIVE_MARKER reply",
    ))])
    .await;
    let title_provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&main_provider.base_url);
    write_subagent_provider_models(
        fixture
            .paths
            .model_catalog
            .as_deref()
            .expect("fixture model catalog"),
        &main_provider.base_url,
        &coach_provider.base_url,
        &title_provider.base_url,
    );
    fixture.seed_auth();
    fixture
        .paths
        .auth_store()
        .save_api_key("agentprov", "coach-test-key")
        .expect("seed coach provider auth");
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach agent\nmode: primary\nmodel: agent-model\ntools: read, glob, subagent\ntemperature: 0.4\nsteps: 3\n---\nCOACH_CUSTOM_PROMPT_MARKER\nAlways end replies with COACH_MARKER.\n",
    );
    write_custom_agent(
        &fixture,
        "reviewer",
        "---\ndescription: Reviewer\nmode: subagent\ntools: read\n---\nREVIEWER_CUSTOM_PROMPT\n",
    );
    write_custom_agent(
        &fixture,
        "helper",
        "---\ndescription: Helper\nmode: all\ntools: read\n---\nHELPER_CUSTOM_PROMPT\n",
    );
    fixture.write_workspace_file("AGENTS.md", "DESKTOP_AGENTS_MARKER_LAST\n");
    let (runtime, sink) = start_runtime(&fixture).await;

    // Picker data on bootstrap: custom primary (`primary` + `all`) only, sorted;
    // Build is implicit and starts selected.
    let boot = runtime.bootstrap().await.expect("bootstrap");
    assert_eq!(boot.agent, "build");
    assert_eq!(boot.model_id, TEST_MODEL);
    let names: Vec<&str> = boot
        .agents
        .iter()
        .map(|agent| agent.name.as_str())
        .collect();
    assert_eq!(names, ["coach", "helper"], "only primary + all, sorted");
    assert_eq!(boot.agents[0].mode, "primary");
    assert_eq!(boot.agents[0].description, "Coach agent");
    assert_eq!(boot.agents[0].scope, "project");
    assert_eq!(boot.agents[0].model.as_deref(), Some("agent-model"));
    assert_eq!(boot.agents[0].tools, "Only: read, glob, subagent");
    assert_eq!(boot.agents[1].mode, "all");
    assert_eq!(boot.agents[1].model, None);

    let created = runtime.new_session().await.expect("new session");
    assert_eq!(created.agent, "build");
    assert_eq!(created.model_id, TEST_MODEL);
    let session_id = created.session.id;

    // Select the custom primary: effective model is the override; the session
    // row's own chat model and agent sidecar stay clean.
    let selected = runtime.set_agent("coach").await.expect("select coach");
    assert_eq!(selected.agent, "coach");
    assert_eq!(
        selected.model_id, "agent-model",
        "SessionDetail/snapshot report the effective override"
    );
    assert_eq!(
        selected
            .session
            .as_ref()
            .map(|session| session.model_id.as_str()),
        Some(TEST_MODEL),
        "the stored chat model is never overwritten by the override"
    );
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .expect("open fixture database");
    assert_eq!(
        repo.get_session_agent(session_id).expect("session agent"),
        Some("coach".to_owned())
    );
    assert_eq!(
        repo.get_session(session_id)
            .expect("session")
            .expect("exists")
            .model_id,
        TEST_MODEL
    );

    // The main turn runs on the coach's override provider/model with its
    // custom prompt, tool allowlist, temperature and the AGENTS-last order.
    runtime
        .send_prompt("hello coach")
        .await
        .expect("send coach prompt");
    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(
        assistant_prose(&idle.messages).contains("COACH_LIVE_MARKER"),
        "coach reply persisted: {}",
        assistant_prose(&idle.messages)
    );
    let coach_requests = non_title_requests(&coach_provider);
    assert_eq!(
        coach_requests.len(),
        1,
        "the main turn hit the override provider"
    );
    let body = &coach_requests[0];
    assert_eq!(request_model(body), "agent-model");
    assert!(
        coach_provider.request_heads().iter().all(|head| head
            .to_ascii_lowercase()
            .contains("x-api-key: coach-test-key")),
        "the override provider's own auth key is used: {:?}",
        coach_provider.request_heads()
    );
    let system = request_system_text(body);
    assert!(
        system.contains("COACH_CUSTOM_PROMPT_MARKER"),
        "custom body was sent"
    );
    assert!(
        system.contains("DESKTOP_AGENTS_MARKER_LAST"),
        "AGENTS stayed in the prompt"
    );
    assert!(
        system.trim_end().ends_with("DESKTOP_AGENTS_MARKER_LAST"),
        "AGENTS stays last: {system}"
    );
    assert!(
        !system.contains("You are a read-only Explore subagent."),
        "the main turn is not the Explore prompt"
    );
    let temperature = request_temperature(body).expect("temperature sent");
    assert!(
        (temperature - 0.4).abs() < 1e-6,
        "temperature {temperature}"
    );
    let tools = request_tool_names(body);
    for expected in ["read", "glob", "subagent"] {
        assert!(
            tools.iter().any(|name| name == expected),
            "coach keeps `{expected}`: {tools:?}"
        );
    }
    for excluded in [
        "write",
        "edit",
        "apply_patch",
        "bash",
        "webfetch",
        "todowrite",
    ] {
        assert!(
            !tools.iter().any(|name| name == excluded),
            "coach allowlist excludes `{excluded}`: {tools:?}"
        );
    }
    let subagent_description = request_subagent_description(body);
    assert!(
        subagent_description.contains("`reviewer`") && subagent_description.contains("`helper`"),
        "subagent/all definitions stay callable: {subagent_description}"
    );
    assert!(
        !subagent_description.contains("`coach`"),
        "primary-only coach is not advertised as a subagent target: {subagent_description}"
    );
    assert!(
        non_title_requests(&main_provider).is_empty(),
        "the coach main turn never hit the chat provider"
    );
    assert!(
        idle.warnings.is_empty(),
        "no fallback warning when the override resolves: {:?}",
        idle.warnings
    );

    // Switching back to Build restores the session's own chat model and runner.
    let back = runtime.set_agent("build").await.expect("back to build");
    assert_eq!(back.agent, "build");
    assert_eq!(back.model_id, TEST_MODEL);
    assert_eq!(
        back.session
            .as_ref()
            .map(|session| session.model_id.as_str()),
        Some(TEST_MODEL)
    );
    assert_eq!(
        repo.get_session_agent(session_id).expect("agent cleared"),
        None
    );
    let before_build = sink.events().len();
    runtime
        .send_prompt("hello build")
        .await
        .expect("send build prompt");
    let build_finished =
        wait_for_turn_finished_from(&sink, session_id, before_build, EVENT_TIMEOUT).await;
    assert!(matches!(
        build_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let build_idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let prose = assistant_prose(&build_idle.messages);
    assert!(
        prose.contains("COACH_LIVE_MARKER") && prose.ends_with("BUILD_ANSWER"),
        "{prose}"
    );
    let main_non_title = non_title_requests(&main_provider);
    assert_eq!(main_non_title.len(), 1, "Build ran on the chat provider");
    assert_eq!(request_model(&main_non_title[0]), TEST_MODEL);
    let build_system = request_system_text(&main_non_title[0]);
    assert!(
        !build_system.contains("COACH_CUSTOM_PROMPT_MARKER"),
        "Build has no coach body"
    );
    assert!(build_system
        .trim_end()
        .ends_with("DESKTOP_AGENTS_MARKER_LAST"));
    assert_eq!(
        non_title_requests(&coach_provider).len(),
        1,
        "Build never calls the coach provider"
    );

    // Per-chat selection: a new chat defaults to Build; reloading the coach
    // chat restores coach and its effective model without changing the DB row.
    runtime.set_agent("coach").await.expect("coach again");
    let other = runtime.new_session().await.expect("new chat B");
    assert_eq!(other.agent, "build", "new chats default to Build");
    assert_eq!(other.model_id, TEST_MODEL);
    let other_id = other.session.id;
    let reloaded = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("reload coach chat");
    assert_eq!(reloaded.agent, "coach");
    assert_eq!(reloaded.model_id, "agent-model");
    let boot_again = runtime.bootstrap().await.expect("bootstrap coach chat");
    assert_eq!(boot_again.agent, "coach");
    assert_eq!(boot_again.model_id, "agent-model");
    assert_eq!(
        boot_again.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert_eq!(
        repo.get_session(session_id)
            .expect("session")
            .expect("exists")
            .model_id,
        TEST_MODEL
    );
    let reloaded_b = runtime
        .load_session(&other_id.to_string())
        .await
        .expect("reload Build chat");
    assert_eq!(reloaded_b.agent, "build");
    assert_eq!(reloaded_b.model_id, TEST_MODEL);

    // A model pick while a custom primary is active returns the chat to Build
    // so the chosen chat model takes effect (and clears the sidecar row).
    runtime
        .set_agent("coach")
        .await
        .expect("coach before model pick");
    let picked = runtime
        .set_model(TEST_MODEL)
        .await
        .expect("model pick resets agent");
    assert_eq!(picked.agent, "build");
    assert_eq!(picked.model_id, TEST_MODEL);
    assert_eq!(
        repo.get_session_agent(other_id)
            .expect("active chat agent cleared"),
        None
    );
    assert_eq!(
        repo.get_session_agent(session_id)
            .expect("other chat keeps coach"),
        Some("coach".to_owned()),
        "clearing one chat's agent never touches another chat"
    );

    runtime.shutdown().await;
    main_provider.shutdown().await;
    coach_provider.shutdown().await;
    title_provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_steps_and_temperature_limit_the_main_turn() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(bash_tool_turn("true"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: bash\ntemperature: 0.4\nsteps: 1\n---\nCOACH_STEP_PROMPT\n",
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.expect("new session").session;
    runtime.set_agent("coach").await.expect("select coach");
    runtime.send_prompt("run one step").await.expect("send");
    let finished = wait_for_turn_finished(&sink, session.id, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::MaxSteps,
                ..
            }
        ),
        "steps: 1 caps the turn after the tool step: {finished:?}"
    );
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    let requests = non_title_requests(&provider);
    assert_eq!(
        requests.len(),
        1,
        "the step budget stopped before a second provider call"
    );
    let body = &requests[0];
    assert_eq!(
        request_model(body),
        TEST_MODEL,
        "Automatic falls back to the chat model"
    );
    let temperature = request_temperature(body).expect("temperature sent");
    assert!(
        (temperature - 0.4).abs() < 1e-6,
        "temperature {temperature}"
    );
    assert_eq!(
        request_tool_names(body),
        vec!["bash".to_owned()],
        "only the allowlisted main tool is advertised"
    );
    assert!(request_system_text(body).contains("COACH_STEP_PROMPT"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_agent_is_idle_only_validates_ids_and_leaves_state_unchanged_on_refusal() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 1.2")),
        ScriptedTurn::new(text_turn("DONE_AFTER_BUSY")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\n---\nCOACH_PROMPT\n",
    );
    write_custom_agent(
        &fixture,
        "reviewer",
        "---\ndescription: Reviewer\nmode: subagent\n---\nREVIEWER_PROMPT\n",
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.expect("new session").session;
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .expect("open fixture database");

    runtime.send_prompt("run slowly").await.expect("send");
    wait_for_tool_started(&sink, session.id, "bash", EVENT_TIMEOUT).await;

    // Busy: clean safe refusal, no cancellation, no state/DB change.
    let error = runtime
        .set_agent("coach")
        .await
        .expect_err("switching while busy must be refused");
    assert_eq!(error, crate::app::AGENT_BUSY_ERROR);
    assert_eq!(error, "Finish the running turn before switching agents.");
    let during = runtime.bootstrap().await.expect("bootstrap while busy");
    assert!(during.busy);
    assert_eq!(
        during.agent, "build",
        "the running turn's agent is unchanged"
    );
    assert_eq!(repo.get_session_agent(session.id).expect("agent"), None);
    let finished = wait_for_turn_finished(&sink, session.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(assistant_prose(&idle.messages), "DONE_AFTER_BUSY");
    assert_eq!(
        non_title_requests(&provider).len(),
        2,
        "the busy refusal did not cancel or restart the Build turn"
    );

    // Validation: empty, unknown, and subagent-only ids are clean errors and
    // never write a row or swap the runner.
    let empty = runtime.set_agent("  ").await.expect_err("empty id refused");
    assert!(empty.contains("agent id cannot be empty"), "{empty}");
    let unknown = runtime
        .set_agent("ghost")
        .await
        .expect_err("unknown id refused");
    assert!(unknown.contains("Unknown agent `ghost`"), "{unknown}");
    assert!(
        unknown.contains("build, coach"),
        "lists available agents: {unknown}"
    );
    let subagent_only = runtime
        .set_agent("reviewer")
        .await
        .expect_err("subagent-only id refused");
    assert!(
        subagent_only.contains("is a subagent and cannot be selected as the main chat agent"),
        "{subagent_only}"
    );
    assert_eq!(runtime.bootstrap().await.expect("bootstrap").agent, "build");
    assert_eq!(repo.get_session_agent(session.id).expect("agent"), None);

    // Explore sessions are read-only and refuse custom agent selection.
    runtime
        .switch_mode(AgentMode::Explore)
        .await
        .expect("explore mode");
    let explore_error = runtime
        .set_agent("coach")
        .await
        .expect_err("Explore refuses agent selection");
    assert_eq!(explore_error, crate::app::AGENT_EXPLORE_ERROR);
    assert_eq!(repo.get_session_agent(session.id).expect("agent"), None);
    runtime
        .switch_mode(AgentMode::Build)
        .await
        .expect("build mode");

    // Idle: select, then clear back to Build; the sidecar follows.
    let selected = runtime.set_agent("coach").await.expect("select coach");
    assert_eq!(selected.agent, "coach");
    assert_eq!(
        repo.get_session_agent(session.id).expect("agent"),
        Some("coach".to_owned())
    );
    let cleared = runtime.set_agent("build").await.expect("back to Build");
    assert_eq!(cleared.agent, "build");
    assert_eq!(repo.get_session_agent(session.id).expect("agent"), None);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_subagent_children_use_their_custom_prompt_and_cannot_recurse() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(named_subagent_tool_turn("helper", "find the facts")),
        ScriptedTurn::new(text_turn("HELPER_CHILD_MARKER")),
        ScriptedTurn::new(text_turn("PARENT_RELAY HELPER_CHILD_MARKER")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    seed_subagent_global_config(&fixture, None);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read, glob, subagent\n---\nCOACH_CUSTOM_PRIMARY_PROMPT\n",
    );
    write_custom_agent(
        &fixture,
        "helper",
        "---\ndescription: Helper\nmode: all\ntools: read\n---\nHELPER_CUSTOM_CHILD_PROMPT\n",
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let created = runtime.new_session().await.expect("new session");
    let session_id = created.session.id;
    runtime.set_agent("coach").await.expect("select coach");
    runtime
        .send_prompt("delegate to the helper")
        .await
        .expect("send");
    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(
        assistant_prose(&idle.messages).ends_with("PARENT_RELAY HELPER_CHILD_MARKER"),
        "parent relayed the child's summary: {}",
        assistant_prose(&idle.messages)
    );

    // Three main-provider calls: coach prompt → helper child → coach follow-up.
    let requests = non_title_requests(&provider);
    assert_eq!(
        requests.len(),
        3,
        "coach parent + custom child + parent follow-up"
    );
    assert!(request_system_text(&requests[0]).contains("COACH_CUSTOM_PRIMARY_PROMPT"));
    assert!(request_tool_names(&requests[0])
        .iter()
        .any(|name| name == "subagent"));
    let child_system = request_system_text(&requests[1]);
    assert!(
        child_system.contains("HELPER_CUSTOM_CHILD_PROMPT"),
        "child uses its own body"
    );
    assert!(
        !child_system.contains("COACH_CUSTOM_PRIMARY_PROMPT"),
        "child has no parent prompt"
    );
    assert_eq!(
        request_tool_names(&requests[1]),
        vec!["read".to_owned()],
        "the child keeps only its allowlisted read-only tool and never `subagent`"
    );
    assert!(request_system_text(&requests[2]).contains("COACH_CUSTOM_PRIMARY_PROMPT"));

    // A real child session was persisted under the coach session.
    let sessions = runtime.list_sessions().await.expect("list sessions");
    let child = sessions
        .iter()
        .find(|session| session.parent_id == Some(session_id) && session.id != session_id)
        .expect("custom child session persisted");
    assert_ne!(child.id, session_id);
    let child_messages = runtime
        .bootstrap()
        .await
        .expect("bootstrap")
        .messages
        .iter()
        .filter(|message| message.session_id == child.id)
        .count();
    assert_eq!(
        child_messages, 0,
        "child transcript never leaks into the parent snapshot"
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_conversation_survives_restart_and_removed_definitions_fall_back_to_build(
) {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("RESTARTED_COACH_ANSWER")),
        ScriptedTurn::new(text_turn("BUILD_AFTER_STALE_AGENT")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\n---\nRESTART_COACH_PROMPT\n",
    );

    // First app run: select coach on a chat and quit.
    let (runtime, _sink) = start_runtime(&fixture).await;
    let session_id = runtime.new_session().await.expect("new session").session.id;
    runtime.set_agent("coach").await.expect("select coach");
    runtime.shutdown().await;

    // Second app run (same DB/state): the chat reloads with coach and runs on
    // its custom prompt without a new selection.
    let (runtime, sink) = start_runtime(&fixture).await;
    let boot = runtime.bootstrap().await.expect("bootstrap after restart");
    assert_eq!(boot.session, None, "no session is auto-loaded on restart");
    let loaded = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load persisted coach chat");
    assert_eq!(loaded.agent, "coach", "per-chat agent survives app restart");
    assert_eq!(loaded.model_id, TEST_MODEL);
    let boot = runtime.bootstrap().await.expect("bootstrap loaded chat");
    assert_eq!(boot.agent, "coach");
    let before = sink.events().len();
    runtime
        .send_prompt("continue after restart")
        .await
        .expect("send");
    let _ = wait_for_turn_finished_from(&sink, session_id, before, EVENT_TIMEOUT).await;
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(assistant_prose(&idle.messages).ends_with("RESTARTED_COACH_ANSWER"));
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 1);
    assert!(request_system_text(&requests[0]).contains("RESTART_COACH_PROMPT"));
    runtime.shutdown().await;

    // Third run: the definition was removed. Loading the chat falls back to
    // Build, clears the stale row and never blocks startup or the next turn.
    std::fs::remove_file(
        fixture
            .workspace
            .join(".opencode")
            .join("agents")
            .join("coach.md"),
    )
    .expect("remove coach definition");
    let (runtime, sink) = start_runtime(&fixture).await;
    let boot = runtime.bootstrap().await.expect("bootstrap without coach");
    assert!(
        boot.agents.is_empty(),
        "no selectable custom primaries remain"
    );
    assert_eq!(boot.agent, "build");
    let loaded = runtime
        .load_session(&session_id.to_string())
        .await
        .expect("load chat with stale agent");
    assert_eq!(
        loaded.agent, "build",
        "removed definition falls back to Build"
    );
    assert_eq!(loaded.model_id, TEST_MODEL);
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .expect("open fixture database");
    assert_eq!(
        repo.get_session_agent(session_id)
            .expect("stale agent cleared"),
        None
    );
    let before = sink.events().len();
    runtime
        .send_prompt("build after stale")
        .await
        .expect("send");
    let _ = wait_for_turn_finished_from(&sink, session_id, before, EVENT_TIMEOUT).await;
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(assistant_prose(&idle.messages).ends_with("BUILD_AFTER_STALE_AGENT"));
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2);
    assert!(!request_system_text(&requests[1]).contains("RESTART_COACH_PROMPT"));
    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_model_override_and_automatic_fallback_warn_without_blocking() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "unknown-model",
        "---\ndescription: Stale model\nmode: primary\nmodel: removed-model\n---\nUNKNOWN_MODEL_PROMPT\n",
    );
    write_custom_agent(
        &fixture,
        "automatic",
        "---\ndescription: Automatic\nmode: primary\n---\nAUTO_PROMPT\n",
    );
    let (runtime, _sink) = start_runtime(&fixture).await;
    // Startup never blocks; both primaries are selectable, the stale override
    // resolves to Automatic (the chat model) and surfaces a warning.
    let boot = runtime
        .bootstrap()
        .await
        .expect("bootstrap with stale override");
    let names: Vec<&str> = boot
        .agents
        .iter()
        .map(|agent| agent.name.as_str())
        .collect();
    assert_eq!(names, ["automatic", "unknown-model"]);
    let selected = runtime
        .set_agent("unknown-model")
        .await
        .expect("select stale-override agent");
    assert_eq!(selected.agent, "unknown-model");
    assert_eq!(
        selected.model_id, TEST_MODEL,
        "falls back to the chat model"
    );
    assert!(
        selected.warnings.iter().any(|warning| warning
            .contains("Custom agent `unknown-model` model `removed-model` is unavailable")),
        "fallback warning surfaced: {:?}",
        selected.warnings
    );
    let auto = runtime
        .set_agent("automatic")
        .await
        .expect("select automatic");
    assert_eq!(auto.agent, "automatic");
    assert_eq!(auto.model_id, TEST_MODEL);
    assert!(
        !auto
            .warnings
            .iter()
            .any(|warning| warning.contains("`automatic`")),
        "no fallback warning for an Automatic agent: {:?}",
        auto.warnings
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T65 IPC wire: `WorkspaceSnapshot.agent` + `agents`, `SessionDetail.agent`,
/// and the idle-only `set_agent` command (`{ agentId }`) round-trip through
/// mock Tauri IPC; unknown and subagent-only ids are clean errors.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_ipc_commands_round_trip_with_the_documented_wire_shape() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read\n---\nIPC_COACH_PROMPT\n",
    );
    write_custom_agent(
        &fixture,
        "reviewer",
        "---\ndescription: Reviewer\nmode: subagent\n---\nIPC_REVIEWER_PROMPT\n",
    );
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let boot = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap IPC");
    assert_eq!(boot["agent"], "build");
    assert_eq!(boot["model_id"], TEST_MODEL);
    let agents = boot["agents"].as_array().expect("agents array");
    assert_eq!(
        agents.len(),
        1,
        "only custom primaries are listed; Build is implicit"
    );
    let agent = agents[0].as_object().expect("agent option object");
    assert_eq!(
        agent.len(),
        6,
        "exact custom-agent keys (name, description, scope, mode, model, tools): {agent:?}"
    );
    for key in ["name", "description", "scope", "mode", "model", "tools"] {
        assert!(
            agent.contains_key(key),
            "missing agent key `{key}`: {agent:?}"
        );
    }
    assert_eq!(agents[0]["name"], "coach");
    assert_eq!(agents[0]["mode"], "primary");
    assert_eq!(agents[0]["scope"], "project");
    assert_eq!(agents[0]["model"], Value::Null);
    assert_eq!(agents[0]["tools"], "Only: read");

    let created = invoke_ipc(&webview, "new_session", json!({})).expect("new_session IPC");
    let session_id = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();
    assert_eq!(created["agent"], "build");
    assert_eq!(created["model_id"], TEST_MODEL);

    // `set_agent` takes camelCase `{ agentId }` and resolves with the snapshot.
    let selected =
        invoke_ipc(&webview, "set_agent", json!({"agentId": "coach"})).expect("set_agent IPC ok");
    assert_eq!(selected["agent"], "coach");
    assert_eq!(selected["session"]["id"], session_id.as_str());
    assert_eq!(
        selected["session"]["model_id"], TEST_MODEL,
        "the session row's chat model is untouched"
    );
    assert_eq!(
        selected["model_id"], TEST_MODEL,
        "coach has no override → Automatic"
    );
    assert_eq!(
        selected["agents"], boot["agents"],
        "the picker list is unchanged by a selection"
    );

    let loaded = invoke_ipc(&webview, "load_session", json!({"sessionId": session_id}))
        .expect("load_session IPC");
    assert_eq!(loaded["agent"], "coach");
    assert_eq!(loaded["model_id"], TEST_MODEL);

    let other = invoke_ipc(&webview, "new_session", json!({})).expect("new_session B IPC");
    assert_eq!(other["agent"], "build");
    let reloaded = invoke_ipc(&webview, "load_session", json!({"sessionId": session_id}))
        .expect("reload A IPC");
    assert_eq!(reloaded["agent"], "coach", "selection is per chat");

    let unknown = invoke_ipc(&webview, "set_agent", json!({"agentId": "ghost"}))
        .expect_err("unknown agent refused");
    let unknown = unknown.as_str().expect("error string");
    assert!(unknown.contains("Unknown agent `ghost`"), "{unknown}");
    assert!(unknown.contains("build, coach"), "{unknown}");
    let subagent_only = invoke_ipc(&webview, "set_agent", json!({"agentId": "reviewer"}))
        .expect_err("subagent-only refused");
    let subagent_only = subagent_only.as_str().expect("error string");
    assert!(
        subagent_only.contains("is a subagent and cannot be selected as the main chat agent"),
        "{subagent_only}"
    );

    let cleared = invoke_ipc(&webview, "set_agent", json!({"agentId": "build"}))
        .expect("set_agent build IPC");
    assert_eq!(cleared["agent"], "build");
    assert_eq!(cleared["model_id"], TEST_MODEL);
    let detail = invoke_ipc(&webview, "load_session", json!({"sessionId": session_id}))
        .expect("load A after clear");
    assert_eq!(detail["agent"], "build");

    // `set_agent` is idle-only: refused while a turn runs (the turn stays alive).
    let slow = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 1.2")),
        ScriptedTurn::new(text_turn("IPC_BUSY_DONE")),
    ])
    .await;
    let busy_fixture = WorkspaceFixture::new(&slow.base_url);
    allow_shell_permissions(&busy_fixture);
    write_custom_agent(
        &busy_fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\n---\nBUSY_COACH_PROMPT\n",
    );
    let busy_runtime =
        Arc::new(AppRuntime::start(busy_fixture.options(), Arc::new(RecordingSink::new())).await);
    let busy_app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build busy mock Tauri application");
    busy_app.manage(Arc::clone(&busy_runtime));
    let busy_webview = WebviewWindowBuilder::new(&busy_app, "main", Default::default())
        .build()
        .expect("create busy mock webview");
    invoke_ipc(&busy_webview, "new_session", json!({})).expect("new busy session");
    invoke_ipc(
        &busy_webview,
        "send_prompt",
        json!({"prompt": "hold the turn open"}),
    )
    .expect("send busy prompt");
    let busy_error = invoke_ipc(&busy_webview, "set_agent", json!({"agentId": "coach"}))
        .expect_err("set_agent while busy refused");
    assert_eq!(
        busy_error,
        "Finish the running turn before switching agents."
    );
    let during = invoke_ipc(&busy_webview, "bootstrap", json!({})).expect("bootstrap busy");
    assert_eq!(during["busy"], true);
    assert_eq!(during["agent"], "build");
    let deadline = Instant::now() + EVENT_TIMEOUT;
    loop {
        let snap = invoke_ipc(&busy_webview, "bootstrap", json!({})).expect("poll idle");
        if snap["busy"] == false {
            break;
        }
        assert!(Instant::now() < deadline, "busy turn did not finish");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let after = invoke_ipc(&busy_webview, "set_agent", json!({"agentId": "coach"}))
        .expect("set_agent after busy");
    assert_eq!(after["agent"], "coach");
    busy_runtime.shutdown().await;
    slow.shutdown().await;

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_pending_draft_first_send_and_fork_inheritance() {
    let provider = MockProvider::start(vec![ScriptedTurn::new(text_turn("COACH_DRAFT_OK"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read\n---\nCOACH_DRAFT_PROMPT\n",
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .expect("open fixture database");

    // A fresh draft has no session: selecting a custom primary is a pending
    // choice that does not create a session or write a row yet.
    let boot = runtime.bootstrap().await.expect("bootstrap draft");
    assert_eq!(boot.agent, "build");
    assert!(boot.session.is_none());
    let pending = runtime.set_agent("coach").await.expect("pending selection");
    assert_eq!(pending.agent, "coach");
    assert_eq!(pending.model_id, TEST_MODEL);
    assert!(
        pending.session.is_none(),
        "selecting an agent on a draft never creates a session"
    );
    assert!(repo.list_sessions().expect("sessions").is_empty());

    // The first send creates the session, persists the pending selection and
    // runs the custom primary's prompt through the real provider.
    let sent = runtime
        .send_prompt("hello from the draft")
        .await
        .expect("send from draft");
    let session_id = sent.session_id;
    let finished = wait_for_turn_finished(&sink, session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(idle.agent, "coach");
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_id)
    );
    assert!(assistant_prose(&idle.messages).ends_with("COACH_DRAFT_OK"));
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 1);
    assert!(
        request_system_text(&requests[0]).contains("COACH_DRAFT_PROMPT"),
        "the pending agent's prompt governed the first turn"
    );
    assert_eq!(
        repo.get_session_agent(session_id).expect("persisted agent"),
        Some("coach".to_owned()),
        "the pending selection is persisted when the session is created"
    );
    assert_eq!(
        repo.get_session(session_id)
            .expect("session row")
            .expect("exists")
            .model_id,
        TEST_MODEL,
        "the session's own chat model stays in sessions.model_id"
    );

    // Forking inherits the selected primary agent and keeps the chat model.
    let forked = runtime.fork_session(None).await.expect("fork coach chat");
    assert_eq!(forked.agent, "coach", "a fork inherits the source agent");
    let fork_id = forked
        .session
        .as_ref()
        .map(|session| session.id)
        .expect("fork session");
    assert_ne!(fork_id, session_id);
    assert_eq!(
        repo.get_session_agent(fork_id).expect("fork agent"),
        Some("coach".to_owned())
    );
    assert_eq!(
        repo.get_session(fork_id)
            .expect("fork row")
            .expect("exists")
            .model_id,
        TEST_MODEL
    );
    let boot_fork = runtime.bootstrap().await.expect("bootstrap fork");
    assert_eq!(boot_fork.agent, "coach");
    assert_eq!(
        boot_fork.session.as_ref().map(|session| session.id),
        Some(fork_id)
    );

    // A new chat defaults to Build and never disturbs the other chats' rows.
    let fresh = runtime.new_session().await.expect("new chat");
    assert_eq!(fresh.agent, "build", "new chats default to Build");
    assert_eq!(fresh.model_id, TEST_MODEL);
    assert_eq!(
        repo.get_session_agent(fork_id).expect("fork keeps coach"),
        Some("coach".to_owned())
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_primary_agent_survives_runtime_rebuilds_without_falling_back_to_build() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("REBUILD_BEFORE")),
        ScriptedTurn::new(text_turn("REBUILD_AFTER")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read\n---\nCOACH_REBUILD_PROMPT\n",
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let session = runtime.new_session().await.expect("new session").session;
    runtime.set_agent("coach").await.expect("select coach");

    // First coach turn.
    runtime
        .send_prompt("before rebuild")
        .await
        .expect("send before");
    let finished = wait_for_turn_finished(&sink, session.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let before = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(assistant_prose(&before.messages).ends_with("REBUILD_BEFORE"));
    assert_eq!(before.agent, "coach");

    // A live-config change rebuilds the runtime (title model here; the same
    // path is shared by permissions, MCP and subagent/title/general model
    // saves). The rebuilt runner must stay on the selected primary agent.
    runtime
        .set_title_model(Some(CHEAP_MODEL))
        .await
        .expect("title-model rebuild");
    let after_rebuild = runtime.bootstrap().await.expect("bootstrap after rebuild");
    assert_eq!(
        after_rebuild.agent, "coach",
        "rebuild preserves the selected agent"
    );
    assert_eq!(after_rebuild.model_id, TEST_MODEL);

    // The next turn still runs the custom prompt, not Build.
    let before_second = sink.events().len();
    runtime
        .send_prompt("after rebuild")
        .await
        .expect("send after");
    let finished =
        wait_for_turn_finished_from(&sink, session.id, before_second, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(assistant_prose(&after.messages).ends_with("REBUILD_AFTER"));
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 2, "both turns hit the provider");
    for body in &requests {
        assert!(
            request_system_text(body).contains("COACH_REBUILD_PROMPT"),
            "the rebuilt runner kept the custom prompt"
        );
        assert!(
            !request_system_text(body).contains("You are a coding agent"),
            "not Build's prompt"
        );
    }
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .expect("open fixture database");
    assert_eq!(
        repo.get_session_agent(session.id).expect("persisted agent"),
        Some("coach".to_owned())
    );
    assert_eq!(
        repo.get_session(session.id)
            .expect("session row")
            .expect("exists")
            .model_id,
        TEST_MODEL
    );
    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T71 — lazy new threads + abandoned empty-session cleanup
// ---------------------------------------------------------------------------

/// T71: `begin_new_thread` enters the ephemeral new-thread state without
/// creating a row; a pending custom primary agent set there is persisted by the
/// first `send_prompt`, which creates the session on demand (T65/T23/T60 path).
/// `new_session` keeps its original create-a-row behavior for T64/API callers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_new_thread_is_ephemeral_and_first_send_creates_session_with_pending_agent() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("EPHEMERAL_FIRST_OK")),
        ScriptedTurn::new(text_turn("EPHEMERAL_SECOND_OK")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    write_custom_agent(
        &fixture,
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read\n---\nCOACH_EPHEMERAL_PROMPT\n",
    );
    let (runtime, sink) = start_runtime(&fixture).await;
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .expect("open fixture database");

    // `new_session` still creates an empty row (T64/API compatibility).
    let legacy = runtime.new_session().await.expect("legacy new_session");
    assert_eq!(repo.list_sessions().expect("sessions").len(), 1);

    // Entering the lazy new-thread state creates nothing and clears the
    // displayed session; the default Build agent is reset for the new draft.
    let ephemeral = runtime.begin_new_thread().await.expect("begin_new_thread");
    assert!(ephemeral.session.is_none(), "no session is displayed");
    assert!(!ephemeral.busy);
    assert_eq!(ephemeral.agent, "build");
    assert_eq!(ephemeral.model_id, TEST_MODEL);
    assert!(ephemeral.messages.is_empty());
    assert_eq!(
        repo.list_sessions().expect("sessions").len(),
        1,
        "begin_new_thread must not create a row"
    );

    // A pending agent choice on the draft stays pending (no row) and is
    // persisted by the first send that creates the session on demand.
    let pending = runtime.set_agent("coach").await.expect("pending agent");
    assert_eq!(pending.agent, "coach");
    assert!(pending.session.is_none());
    assert_eq!(repo.list_sessions().expect("sessions").len(), 1);

    let sent = runtime
        .send_prompt("hello from the ephemeral draft")
        .await
        .expect("first send from ephemeral thread");
    let first_id = sent.session_id;
    assert_ne!(first_id, legacy.session.id);
    let finished = wait_for_turn_finished(&sink, first_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(first_id)
    );
    assert_eq!(idle.agent, "coach");
    assert!(assistant_prose(&idle.messages).ends_with("EPHEMERAL_FIRST_OK"));
    assert_eq!(
        repo.get_session_agent(first_id).expect("persisted agent"),
        Some("coach".to_owned()),
        "the pending agent selection is persisted when the row is created on demand"
    );
    let requests = non_title_requests(&provider);
    assert_eq!(requests.len(), 1);
    assert!(
        request_system_text(&requests[0]).contains("COACH_EPHEMERAL_PROMPT"),
        "the pending custom primary governed the first turn"
    );
    assert_eq!(
        repo.list_sessions().expect("sessions").len(),
        2,
        "exactly one row was created by the first send"
    );

    // Leaving the adopted session again returns to the ephemeral draft;
    // another first send creates a second real row.
    let again = runtime.begin_new_thread().await.expect("begin again");
    assert!(again.session.is_none());
    assert_eq!(again.agent, "build", "a fresh draft resets to Build");
    assert_eq!(repo.list_sessions().expect("sessions").len(), 2);
    let second_sent = runtime
        .send_prompt("second ephemeral send")
        .await
        .expect("second first-send");
    assert_ne!(second_sent.session_id, first_id);
    let second_finished =
        wait_for_turn_finished(&sink, second_sent.session_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        second_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    assert_eq!(repo.list_sessions().expect("sessions").len(), 3);

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T71/T64: `begin_new_thread` while a turn runs clears only the displayed
/// session — the running turn keeps going in the background, the snapshot
/// reports `session: null` + `busy: true` + `running_session_id`, and the next
/// send after the hidden finish creates the session on demand.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn begin_new_thread_while_running_keeps_turn_and_creates_on_next_send() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(bash_tool_turn("sleep 0.9")),
        ScriptedTurn::new(text_turn("A final answer")),
        ScriptedTurn::new(text_turn("N follow-up answer")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    allow_shell_permissions(&fixture);
    let (runtime, sink) = start_runtime(&fixture).await;

    let session_a = runtime.new_session().await.expect("session A").session;
    runtime
        .send_prompt("run the slow command in A")
        .await
        .expect("prompt accepted in A");
    wait_for_tool_started(&sink, session_a.id, "bash", EVENT_TIMEOUT).await;

    let ephemeral = runtime
        .begin_new_thread()
        .await
        .expect("begin_new_thread while running must not cancel the turn");
    assert!(
        ephemeral.session.is_none(),
        "the workbench shows the new draft"
    );
    assert!(ephemeral.busy, "A's turn is still running");
    assert_eq!(ephemeral.running_session_id, Some(session_a.id));
    assert!(ephemeral.messages.is_empty());
    let snapshot = runtime
        .bootstrap()
        .await
        .expect("bootstrap new-thread while A runs");
    assert!(snapshot.session.is_none());
    assert!(snapshot.busy);
    assert_eq!(snapshot.running_session_id, Some(session_a.id));
    assert!(
        snapshot
            .sessions
            .iter()
            .any(|session| session.id == session_a.id),
        "the running session stays in the workspace list"
    );
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, .. } if *session_id == session_a.id
        )),
        "begin_new_thread must not cancel the running turn"
    );
    // T70: the ephemeral thread is idle while A runs in the background, so a
    // send from here would start a second concurrent turn (covered by the T70
    // concurrency suite). This test keeps exercising the hidden-finish path.

    // A's turn completes hidden: no auto-jump, running state clears and the
    // ephemeral draft stays displayed.
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    assert_eq!(idle.running_session_id, None);
    assert!(
        idle.session.is_none(),
        "no auto-jump into the finished session"
    );
    assert!(idle.messages.is_empty());

    let sent = runtime
        .send_prompt("follow up from the new thread")
        .await
        .expect("send from the ephemeral thread after the hidden finish");
    let new_id = sent.session_id;
    assert_ne!(new_id, session_a.id);
    let new_finished = wait_for_turn_finished(&sink, new_id, EVENT_TIMEOUT).await;
    assert!(matches!(
        new_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let after = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        after.session.as_ref().map(|session| session.id),
        Some(new_id)
    );
    assert!(assistant_prose(&after.messages).ends_with("N follow-up answer"));

    let returned = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("return to A");
    assert_eq!(assistant_prose(&returned.messages), "A final answer");
    assert!(has_user_text(
        &returned.messages,
        "run the slow command in A"
    ));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T71: empty-session candidates are only top-level, childless, default-title,
/// zero-message rows; renaming/children/content keep a row. Pruning honours
/// keep ids and never deletes the protected rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn empty_session_list_and_prune_only_touch_abandoned_rows() {
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("EMPTY_PRUNE_CONTENT_OK"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let repo = opencode_storage::repository::SqliteRepository::open(
        opencode_tui::runtime::database_path(&fixture.paths),
    )
    .expect("open fixture database");

    // e1: abandoned empty row.
    let e1 = runtime.new_session().await.expect("e1").session;
    // e2: empty but explicitly renamed → user intent, never hidden/pruned.
    let e2 = runtime.new_session().await.expect("e2").session;
    runtime
        .rename_session("Renamed empty")
        .await
        .expect("rename e2");
    // c: has messages → never a candidate.
    let c = runtime.new_session().await.expect("c").session;
    runtime
        .send_prompt("hello content")
        .await
        .expect("send content");
    let finished = wait_for_turn_finished(&sink, c.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    // p: empty untitled parent with a child → not a candidate.
    let p = runtime.new_session().await.expect("p").session;
    let workspace_key = runtime.bootstrap().await.expect("bootstrap").workspace_path;
    let child = repo
        .create_session(
            &opencode_storage::repository::NewSession::new(workspace_key.as_str(), TEST_MODEL)
                .with_parent_id(p.id),
        )
        .expect("child session");
    // e3: another abandoned empty row (displayed).
    let e3 = runtime.new_session().await.expect("e3").session;

    let listed = runtime.list_empty_sessions().await.expect("list empties");
    let mut listed_sorted = listed.clone();
    listed_sorted.sort();
    let mut expected = vec![e1.id.to_string(), e3.id.to_string()];
    expected.sort();
    assert_eq!(
        listed_sorted, expected,
        "only e1/e3 are abandoned empties: {listed:?}"
    );

    // Keeping e3 (as the WebView would for the active draft) prunes only e1.
    let kept = runtime
        .prune_empty_sessions(&[e3.id.to_string()])
        .await
        .expect("prune with keep");
    assert_eq!(kept, vec![e1.id.to_string()]);
    let remaining: Vec<Uuid> = repo
        .list_sessions()
        .expect("sessions after prune")
        .into_iter()
        .map(|session| session.id)
        .collect();
    for kept_id in [e2.id, c.id, p.id, child.id, e3.id] {
        assert!(
            remaining.contains(&kept_id),
            "kept session {kept_id} survived"
        );
    }
    assert!(
        !remaining.contains(&e1.id),
        "abandoned empty row was removed"
    );
    assert_eq!(
        runtime.list_empty_sessions().await.expect("list"),
        vec![e3.id.to_string()]
    );

    // Entering the ephemeral draft creates no row; pruning with no keep ids
    // removes the remaining abandoned empty e3 but nothing else.
    let ephemeral = runtime.begin_new_thread().await.expect("begin_new_thread");
    assert!(ephemeral.session.is_none());
    assert_eq!(repo.list_sessions().expect("sessions").len(), 5);
    let removed = runtime
        .prune_empty_sessions(&[])
        .await
        .expect("prune all empties");
    assert_eq!(removed, vec![e3.id.to_string()]);
    assert_eq!(repo.list_sessions().expect("sessions").len(), 4);
    assert!(runtime
        .list_empty_sessions()
        .await
        .expect("list")
        .is_empty());

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T71: the three new Tauri commands are registered with the documented wire
/// shape: `begin_new_thread` → WorkspaceSnapshot with `session: null`,
/// `list_empty_sessions` → `Vec<String>`, `prune_empty_sessions { keepIds }`
/// (camelCase) → removed ids. A first send from the ephemeral draft creates
/// the real session through `send_prompt`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_thread_and_empty_session_ipc_commands_are_registered() {
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("IPC_EPHEMERAL_OK"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // New session keeps its T64/API behavior: it creates an empty row.
    let created = invoke_ipc(&webview, "new_session", json!({})).expect("new_session IPC ok");
    let empty_id = created["session"]["id"]
        .as_str()
        .expect("session id")
        .to_owned();

    // begin_new_thread clears the displayed session without adding a row.
    let cleared =
        invoke_ipc(&webview, "begin_new_thread", json!({})).expect("begin_new_thread IPC ok");
    assert!(cleared["session"].is_null());
    assert_eq!(cleared["busy"], false);
    assert_eq!(cleared["agent"], "build");
    assert_eq!(cleared["messages"], json!([]));
    let listed =
        invoke_ipc(&webview, "list_empty_sessions", json!({})).expect("list_empty_sessions IPC ok");
    assert_eq!(listed, json!([empty_id]));

    // `keepIds` is camelCase on the wire; a kept id is not pruned.
    let kept = invoke_ipc(
        &webview,
        "prune_empty_sessions",
        json!({ "keepIds": [empty_id] }),
    )
    .expect("prune_empty_sessions keep IPC ok");
    assert_eq!(kept, json!([]));
    let removed = invoke_ipc(&webview, "prune_empty_sessions", json!({ "keepIds": [] }))
        .expect("prune_empty_sessions IPC ok");
    assert_eq!(removed, json!([empty_id]));

    // First send from the ephemeral draft creates the real session on demand.
    let sent = invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "hello from the IPC draft"}),
    )
    .expect("send_prompt from ephemeral draft IPC ok");
    let new_id = sent["session_id"]
        .as_str()
        .expect("new session id")
        .to_owned();
    assert_ne!(new_id, empty_id);
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id.to_string()),
        Some(new_id.clone())
    );
    let after = invoke_ipc(&webview, "list_empty_sessions", json!({})).expect("list after send");
    assert_eq!(
        after,
        json!([]),
        "the created session has content and is not empty"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T79 — custom commands manager
// ---------------------------------------------------------------------------

fn custom_command_input(name: &str, scope: &str) -> crate::dto::CustomCommandInputDto {
    crate::dto::CustomCommandInputDto {
        name: name.to_owned(),
        description: "Review a change with the team checklist".to_owned(),
        argument_hint: Some("<focus>".to_owned()),
        body: "Review the following carefully: $ARGUMENTS".to_owned(),
        scope: scope.to_owned(),
    }
}

fn custom_command_names(menu: &crate::dto::ComposerMenu) -> Vec<(String, bool)> {
    menu.commands
        .iter()
        .map(|command| (command.name.clone(), command.builtin))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_commands_crud_updates_overview_and_slash_menu_live_and_preserves_scopes() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    // Baseline: eight TUI built-ins in the host menu, no custom files.
    let menu = runtime.composer_menu().await.expect("baseline menu");
    assert_eq!(menu.commands.len(), 8);
    assert!(menu.commands.iter().all(|command| command.builtin));
    let overview = runtime
        .settings_overview()
        .await
        .expect("baseline overview");
    assert!(overview.custom_commands.is_empty());
    assert!(overview.custom_command_notices.is_empty());

    // Create a project command: it appears in the overview and slash menu at
    // once (both read the command directories live; no runtime rebuild).
    let overview = runtime
        .save_custom_command(custom_command_input("review2", "project"))
        .await
        .expect("save project command");
    assert_eq!(overview.custom_commands.len(), 1);
    let row = &overview.custom_commands[0];
    let project_path = fixture.workspace.join(".opencode/commands/review2.md");
    assert_eq!(row.name, "review2");
    assert_eq!(
        row.description.as_deref(),
        Some("Review a change with the team checklist")
    );
    assert_eq!(row.argument_hint.as_deref(), Some("<focus>"));
    assert_eq!(row.template, "Review the following carefully: $ARGUMENTS");
    assert_eq!(row.scope, "project");
    assert_eq!(row.path, opencode_core::normalize_path(&project_path));
    assert!(!row.overrides_global);
    assert!(!row.shadowed);
    assert!(row.extra_fields.is_empty());
    assert!(overview.custom_command_notices.is_empty());
    let written = std::fs::read_to_string(&project_path).expect("read saved project command");
    assert!(written.starts_with("---\ndescription: \"Review a change with the team checklist\"\n"));
    assert!(written.contains("argument-hint: \"<focus>\"\n"));
    assert!(written.ends_with("Review the following carefully: $ARGUMENTS\n"));
    assert_eq!(
        std::fs::read_dir(fixture.workspace.join(".opencode/commands"))
            .expect("read commands dir")
            .count(),
        1,
        "only the one command file is written (no temp leftovers)"
    );
    let global_dir = fixture.paths.global_commands_dir.clone();
    assert!(
        !global_dir.exists(),
        "project save never touches the global layer"
    );

    let menu = runtime.composer_menu().await.expect("menu after save");
    assert_eq!(
        custom_command_names(&menu),
        vec![
            ("plan".to_owned(), true),
            ("build".to_owned(), true),
            ("compact".to_owned(), true),
            ("undo".to_owned(), true),
            ("redo".to_owned(), true),
            ("clear".to_owned(), true),
            ("model".to_owned(), true),
            ("sessions".to_owned(), true),
            ("review2".to_owned(), false),
        ],
        "TUI built-ins stay in palette order; custom command appended"
    );
    let custom = menu
        .commands
        .iter()
        .find(|command| command.name == "review2")
        .expect("custom menu row");
    assert_eq!(
        custom.description,
        "Review a change with the team checklist"
    );
    assert_eq!(custom.hint.as_deref(), Some("<focus>"));
    assert_eq!(
        custom.template.as_deref(),
        Some("Review the following carefully: $ARGUMENTS")
    );
    assert!(
        menu.files.iter().all(|path| !path.contains(".opencode")),
        "hidden command files stay out of @files"
    );

    // Editing the same name in the same scope updates the one file and both
    // the overview and the menu.
    let mut edit = custom_command_input("review2", "project");
    edit.description = "Edited description".to_owned();
    edit.body = "Edited template: $ARGUMENTS".to_owned();
    let overview = runtime
        .save_custom_command(edit)
        .await
        .expect("edit project command");
    assert_eq!(overview.custom_commands.len(), 1);
    assert_eq!(
        overview.custom_commands[0].description.as_deref(),
        Some("Edited description")
    );
    assert_eq!(
        overview.custom_commands[0].template,
        "Edited template: $ARGUMENTS"
    );
    assert_eq!(
        std::fs::read_dir(fixture.workspace.join(".opencode/commands"))
            .expect("read commands dir")
            .count(),
        1,
        "editing replaces the same file"
    );
    let menu = runtime.composer_menu().await.expect("menu after edit");
    let custom = menu
        .commands
        .iter()
        .find(|command| command.name == "review2")
        .expect("custom row after edit");
    assert_eq!(
        custom.template.as_deref(),
        Some("Edited template: $ARGUMENTS")
    );

    // A global command with the same name is a separate file: both rows stay
    // visible in Settings and the project one wins in the effective menu.
    let mut global = custom_command_input("review2", "global");
    global.description = "Global variant".to_owned();
    global.body = "Global template: $ARGUMENTS".to_owned();
    global.argument_hint = None;
    let overview = runtime
        .save_custom_command(global)
        .await
        .expect("save global command");
    assert_eq!(overview.custom_commands.len(), 2, "both scopes stay listed");
    let project_row = &overview.custom_commands[0];
    assert_eq!(project_row.scope, "project");
    assert!(
        project_row.overrides_global,
        "project row overrides the global command"
    );
    assert!(!project_row.shadowed);
    let global_row = &overview.custom_commands[1];
    assert_eq!(global_row.scope, "global");
    assert!(!global_row.overrides_global);
    assert!(
        global_row.shadowed,
        "global row is shadowed by the project command"
    );
    assert_eq!(global_row.template, "Global template: $ARGUMENTS");
    assert_eq!(global_row.argument_hint, None);
    assert!(fixture
        .paths
        .global_commands_dir
        .join("review2.md")
        .is_file());
    let menu = runtime
        .composer_menu()
        .await
        .expect("menu with both scopes");
    let custom_rows: Vec<&crate::dto::ComposerCommand> = menu
        .commands
        .iter()
        .filter(|command| !command.builtin)
        .collect();
    assert_eq!(
        custom_rows.len(),
        1,
        "project command overrides the global one in the menu"
    );
    assert_eq!(custom_rows[0].name, "review2");
    assert_eq!(
        custom_rows[0].template.as_deref(),
        Some("Edited template: $ARGUMENTS")
    );
    assert_eq!(custom_rows[0].description, "Edited description");
    assert_eq!(
        menu.commands
            .iter()
            .filter(|command| command.builtin)
            .count(),
        8
    );

    // A malformed file added after startup: the tolerant menu/overview keep
    // working with a notice, the malformed file is never overwritten, and the
    // valid commands are untouched.
    let broken_path = fixture.workspace.join(".opencode/commands/broken.md");
    let malformed = "---\ndescription: \"unterminated\n---\nBroken body\n";
    std::fs::write(&broken_path, malformed).expect("write malformed command");
    let overview = runtime
        .settings_overview()
        .await
        .expect("overview with malformed");
    assert_eq!(overview.custom_commands.len(), 2, "valid rows still listed");
    assert_eq!(overview.custom_command_notices.len(), 1);
    assert!(overview.custom_command_notices[0].contains("/broken"));
    assert!(overview.custom_command_notices[0].contains("unterminated"));
    let menu = runtime
        .composer_menu()
        .await
        .expect("menu with malformed file");
    let custom_rows: Vec<&str> = menu
        .commands
        .iter()
        .filter(|command| !command.builtin)
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(custom_rows, vec!["review2"]);
    let error = runtime
        .save_custom_command(custom_command_input("broken", "project"))
        .await
        .expect_err("malformed existing file must not be overwritten");
    assert!(error.contains("malformed"), "{error}");
    assert_eq!(
        std::fs::read_to_string(&broken_path).expect("read broken"),
        malformed
    );
    std::fs::remove_file(&broken_path).expect("remove malformed file for the delete checks");

    // Delete the global layer first: the project command stays effective.
    let overview = runtime
        .delete_custom_command("review2", "global")
        .await
        .expect("delete global command");
    assert_eq!(overview.custom_commands.len(), 1);
    assert_eq!(overview.custom_commands[0].scope, "project");
    assert!(!overview.custom_commands[0].overrides_global);
    assert!(!fixture
        .paths
        .global_commands_dir
        .join("review2.md")
        .exists());
    assert!(project_path.is_file());
    assert_eq!(
        runtime
            .composer_menu()
            .await
            .expect("menu after global delete")
            .commands
            .iter()
            .filter(|command| !command.builtin)
            .count(),
        1
    );

    // Delete the project layer: no custom commands remain; the built-ins and
    // the other command files are intact.
    let overview = runtime
        .delete_custom_command("review2", "project")
        .await
        .expect("delete project command");
    assert!(overview.custom_commands.is_empty());
    assert!(!project_path.exists());
    let menu = runtime.composer_menu().await.expect("menu after deletes");
    assert_eq!(menu.commands.len(), 8);
    assert!(menu.commands.iter().all(|command| command.builtin));
    let error = runtime
        .delete_custom_command("review2", "project")
        .await
        .expect_err("second delete is not found");
    assert_eq!(
        error,
        "command `/review2` was not found in the project scope"
    );

    // Validation and path-safety errors are clean strings and never write.
    let error = runtime
        .save_custom_command(custom_command_input("review", "project"))
        .await
        .expect_err("reserved built-in name");
    assert!(error.contains("built-in command"), "{error}");
    let error = runtime
        .save_custom_command(custom_command_input("../escape", "project"))
        .await
        .expect_err("path-like name");
    assert!(error.contains("not a valid command name"), "{error}");
    let mut empty_description = custom_command_input("standup", "project");
    empty_description.description = "   ".to_owned();
    let error = runtime
        .save_custom_command(empty_description)
        .await
        .expect_err("empty description");
    assert!(error.contains("description"), "{error}");
    let mut oversized = custom_command_input("standup", "project");
    oversized.body = "x".repeat(opencode_integrations::config::COMMAND_BODY_MAX_BYTES + 1);
    let error = runtime
        .save_custom_command(oversized)
        .await
        .expect_err("oversized body");
    assert!(error.contains("16 KiB"), "{error}");
    let error = runtime
        .save_custom_command(custom_command_input("standup", "elsewhere"))
        .await
        .expect_err("unknown scope");
    assert!(error.contains("unknown command scope"), "{error}");
    assert!(!fixture
        .workspace
        .join(".opencode/commands/review.md")
        .exists());
    assert!(!fixture
        .workspace
        .join(".opencode/commands/standup.md")
        .exists());
    assert!(!fixture.workspace.join("escape.md").exists());
    assert_eq!(
        std::fs::read_dir(fixture.workspace.join(".opencode/commands"))
            .expect("read commands dir")
            .count(),
        0,
        "failed saves never leave files behind"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_commands_can_be_saved_while_a_turn_runs_and_follow_workspace_switches() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("slow reply"),
        Duration::from_millis(1500),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, _sink) = start_runtime(&fixture).await;

    let overview = runtime
        .save_custom_command(custom_command_input("review2", "project"))
        .await
        .expect("save before turn");
    assert_eq!(overview.custom_commands.len(), 1);

    // Start a slow turn: saving/deleting a command while it runs is allowed
    // (it only affects future prompts) and does not cancel the turn.
    runtime.new_session().await.expect("new session");
    runtime
        .send_prompt("slow turn")
        .await
        .expect("send slow turn");
    let mut busy = false;
    let deadline = Instant::now() + Duration::from_millis(1000);
    while Instant::now() < deadline {
        if runtime.snapshot().await.expect("snapshot").busy {
            busy = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(busy, "the delayed turn should report busy");

    let overview = runtime
        .save_custom_command(custom_command_input("standup", "project"))
        .await
        .expect("save while a turn is running");
    let names: Vec<&str> = overview
        .custom_commands
        .iter()
        .map(|row| row.name.as_str())
        .collect();
    assert_eq!(names, ["review2", "standup"]);
    let menu = runtime.composer_menu().await.expect("menu while busy");
    let custom_rows: Vec<&str> = menu
        .commands
        .iter()
        .filter(|command| !command.builtin)
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(custom_rows, ["review2", "standup"]);
    assert_eq!(
        menu.commands
            .iter()
            .filter(|command| command.builtin)
            .count(),
        8,
        "TUI built-ins are unaffected by custom commands"
    );

    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy, "the running turn still finishes normally");

    // Switching workspace reloads project commands from the new workspace's
    // `.opencode/commands`; the old workspace's commands are not shown.
    let second = fixture.add_workspace("workspace-two");
    let second_commands = second.join(".opencode/commands");
    std::fs::create_dir_all(&second_commands).expect("create second commands dir");
    std::fs::write(
        second_commands.join("other.md"),
        "---\ndescription: Other workspace command\n---\nOther body: $ARGUMENTS\n",
    )
    .expect("write other workspace command");
    runtime
        .open_workspace(&second.to_string_lossy())
        .await
        .expect("switch to workspace two");
    let menu = runtime
        .composer_menu()
        .await
        .expect("menu in workspace two");
    let custom_rows: Vec<&str> = menu
        .commands
        .iter()
        .filter(|command| !command.builtin)
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(
        custom_rows,
        ["other"],
        "project commands follow the active workspace"
    );
    let overview = runtime
        .settings_overview()
        .await
        .expect("overview in workspace two");
    assert_eq!(overview.custom_commands.len(), 1);
    assert_eq!(overview.custom_commands[0].name, "other");
    assert_eq!(overview.custom_commands[0].scope, "project");
    assert_eq!(overview.custom_command_notices.len(), 0);

    // A project save writes into the active workspace, never the previous one.
    runtime
        .save_custom_command(custom_command_input("second", "project"))
        .await
        .expect("save in workspace two");
    assert!(second_commands.join("second.md").is_file());
    assert!(!fixture
        .workspace
        .join(".opencode/commands/second.md")
        .exists());
    let menu = runtime
        .composer_menu()
        .await
        .expect("menu after second save");
    let custom_rows: Vec<&str> = menu
        .commands
        .iter()
        .filter(|command| !command.builtin)
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(custom_rows, ["other", "second"]);

    // Switching back restores the first workspace's commands and hides the
    // other workspace's project commands.
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("switch back to workspace one");
    let menu = runtime
        .composer_menu()
        .await
        .expect("menu back in workspace one");
    let custom_rows: Vec<&str> = menu
        .commands
        .iter()
        .filter(|command| !command.builtin)
        .map(|command| command.name.as_str())
        .collect();
    assert_eq!(custom_rows, ["review2", "standup"]);

    runtime.shutdown().await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn custom_command_ipc_save_delete_and_composer_menu_refresh_wire() {
    let provider = MockProvider::start(Vec::new()).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);

    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    // Baseline: overview carries the additive custom-command keys and the host
    // menu carries only the eight built-ins.
    let overview =
        invoke_ipc(&webview, "get_settings_overview", json!({})).expect("baseline overview IPC ok");
    assert_eq!(overview["custom_commands"], json!([]));
    assert_eq!(overview["custom_command_notices"], json!([]));
    let menu = invoke_ipc(&webview, "get_composer_menu", json!({})).expect("baseline menu IPC ok");
    assert_eq!(menu["commands"].as_array().expect("commands").len(), 8);

    // `save_custom_command` takes `{ input: { ...snake_case fields } }` and
    // resolves with the refreshed overview (same shape as `get_settings_overview`).
    let saved = invoke_ipc(
        &webview,
        "save_custom_command",
        json!({
            "input": {
                "name": "review2",
                "description": "Review with the team checklist",
                "argument_hint": "<focus>",
                "body": "Review the diff carefully: $ARGUMENTS",
                "scope": "project"
            }
        }),
    )
    .expect("save_custom_command IPC ok");
    let rows = saved["custom_commands"]
        .as_array()
        .expect("custom_commands rows");
    assert_eq!(rows.len(), 1);
    let row = rows[0].as_object().expect("custom command row object");
    let mut row_keys: Vec<&str> = row.keys().map(String::as_str).collect();
    row_keys.sort_unstable();
    assert_eq!(
        row_keys,
        [
            "argument_hint",
            "description",
            "extra_fields",
            "name",
            "overrides_global",
            "path",
            "scope",
            "shadowed",
            "template"
        ],
        "exact custom command row keys"
    );
    assert_eq!(rows[0]["name"], "review2");
    assert_eq!(rows[0]["description"], "Review with the team checklist");
    assert_eq!(rows[0]["argument_hint"], "<focus>");
    assert_eq!(rows[0]["template"], "Review the diff carefully: $ARGUMENTS");
    assert_eq!(rows[0]["scope"], "project");
    assert_eq!(rows[0]["overrides_global"], false);
    assert_eq!(rows[0]["shadowed"], false);
    assert_eq!(rows[0]["extra_fields"], json!([]));
    let path = rows[0]["path"].as_str().expect("row path");
    assert!(
        path.ends_with("/.opencode/commands/review2.md"),
        "normalized path: {path}"
    );
    assert!(path.starts_with('/'), "absolute normalized path: {path}");
    assert!(
        std::path::Path::new(path).is_file(),
        "saved file exists at {path}"
    );

    // Slash menu is refreshed immediately: the custom command follows the
    // eight built-ins with its template and hint intact.
    let menu = invoke_ipc(&webview, "get_composer_menu", json!({}))
        .expect("composer menu after save IPC ok");
    let commands = menu["commands"].as_array().expect("commands");
    assert_eq!(commands.len(), 9);
    assert_eq!(commands[8]["name"], "review2");
    assert_eq!(commands[8]["builtin"], false);
    assert_eq!(commands[8]["description"], "Review with the team checklist");
    assert_eq!(commands[8]["hint"], "<focus>");
    assert_eq!(
        commands[8]["template"],
        "Review the diff carefully: $ARGUMENTS"
    );

    // Saving a global command with the same name keeps both rows; the project
    // command wins in the menu and the global row is marked shadowed.
    let saved = invoke_ipc(
        &webview,
        "save_custom_command",
        json!({
            "input": {
                "name": "review2",
                "description": "Global variant",
                "body": "Global template: $ARGUMENTS",
                "scope": "global"
            }
        }),
    )
    .expect("save global command IPC ok");
    let rows = saved["custom_commands"].as_array().expect("rows");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["scope"], "project");
    assert_eq!(rows[0]["overrides_global"], true);
    assert_eq!(rows[0]["shadowed"], false);
    assert_eq!(rows[1]["scope"], "global");
    assert_eq!(rows[1]["overrides_global"], false);
    assert_eq!(rows[1]["shadowed"], true);
    assert_eq!(rows[1]["argument_hint"], json!(null));
    let menu = invoke_ipc(&webview, "get_composer_menu", json!({})).expect("menu with shadowing");
    let commands = menu["commands"].as_array().expect("commands");
    let custom: Vec<&Value> = commands
        .iter()
        .filter(|command| command["builtin"] == false)
        .collect();
    assert_eq!(custom.len(), 1);
    assert_eq!(
        custom[0]["template"],
        "Review the diff carefully: $ARGUMENTS"
    );

    // Reserved built-in names and path-like names are clean IPC errors; the
    // rejected saves leave both scopes unchanged.
    let error = invoke_ipc(
        &webview,
        "save_custom_command",
        json!({
            "input": {
                "name": "review",
                "description": "Shadow the built-in",
                "body": "nope",
                "scope": "project"
            }
        }),
    )
    .expect_err("reserved name must be rejected over IPC");
    let error_text = error
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string());
    assert!(error_text.contains("built-in command"), "{error_text}");
    let error = invoke_ipc(
        &webview,
        "save_custom_command",
        json!({
            "input": {
                "name": "../escape",
                "description": "Escape",
                "body": "nope",
                "scope": "project"
            }
        }),
    )
    .expect_err("path-like name must be rejected over IPC");
    let error_text = error
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string());
    assert!(
        error_text.contains("not a valid command name"),
        "{error_text}"
    );
    assert!(!fixture
        .workspace
        .join(".opencode/commands/review.md")
        .exists());
    assert!(!fixture.workspace.join("escape.md").exists());

    // Delete global: resolves with the refreshed overview and the project
    // command stays in the menu. Delete project: the custom command disappears
    // from both the overview and the slash menu; a second delete is a clean
    // not-found error.
    let after_global = invoke_ipc(
        &webview,
        "delete_custom_command",
        json!({"name": "review2", "scope": "global"}),
    )
    .expect("delete global IPC ok");
    assert_eq!(
        after_global["custom_commands"]
            .as_array()
            .expect("rows")
            .len(),
        1
    );
    assert_eq!(after_global["custom_commands"][0]["scope"], "project");
    assert_eq!(
        invoke_ipc(&webview, "get_composer_menu", json!({})).expect("menu after global delete")
            ["commands"]
            .as_array()
            .expect("commands")
            .len(),
        9,
        "project command still in the menu"
    );
    let after_project = invoke_ipc(
        &webview,
        "delete_custom_command",
        json!({"name": "review2", "scope": "project"}),
    )
    .expect("delete project IPC ok");
    assert_eq!(after_project["custom_commands"], json!([]));
    let menu = invoke_ipc(&webview, "get_composer_menu", json!({})).expect("menu after delete");
    assert_eq!(menu["commands"].as_array().expect("commands").len(), 8);
    assert!(
        menu["commands"]
            .as_array()
            .expect("commands")
            .iter()
            .all(|command| command["builtin"] == true),
        "only the eight built-ins remain"
    );
    let error = invoke_ipc(
        &webview,
        "delete_custom_command",
        json!({"name": "review2", "scope": "project"}),
    )
    .expect_err("second delete IPC error");
    let error_text = error
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| error.to_string());
    assert_eq!(
        error_text,
        "command `/review2` was not found in the project scope"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

// ---------------------------------------------------------------------------
// T78: targeted background Stop/Steer + lifecycle policy under concurrency
// ---------------------------------------------------------------------------

/// T78: `cancel_session_turn` stops exactly the targeted running turn while the
/// displayed session and other concurrent turns keep going. Idle, unknown and
/// malformed targets are clean errors; after a turn ends the same target is an
/// idle error (a Stop racing a finish), never a cross-session cancellation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_session_turn_stops_only_the_target_and_is_idle_race_safe() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(text_turn("A slow answer"), Duration::from_millis(3000)),
        ScriptedTurn::delayed(text_turn("B concurrent answer"), Duration::from_millis(900)),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;

    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("slow prompt A")
        .await
        .expect("A turn accepted");
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;

    // Display B and start B's turn too: A is a hidden background turn now.
    let viewed_b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    assert!(!viewed_b.busy);
    assert_eq!(viewed_b.running_session_ids, vec![session_a.id.to_string()]);
    runtime
        .send_prompt("slow prompt B")
        .await
        .expect("B turn accepted while A runs");
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    assert_eq!(runtime.running_turns_debug().await.len(), 2);

    // T78: targeted background Stop on the hidden session A.
    assert!(
        runtime
            .cancel_session_turn(&session_a.id.to_string())
            .await
            .expect("targeted Stop A"),
        "the targeted turn was signalled"
    );
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(
        matches!(
            finished_a,
            AgentEvent::TurnFinished {
                reason: TurnStopReason::Cancelled,
                ..
            }
        ),
        "A's turn was cancelled: {finished_a:?}"
    );
    let running_after_a = runtime.running_turns_debug().await;
    assert_eq!(running_after_a.len(), 1, "only B keeps running");
    assert_eq!(running_after_a[0].0, session_b.id);

    // Unknown UUID and malformed ids are clean errors; neither touches B.
    let unknown = runtime
        .cancel_session_turn(&Uuid::new_v4().to_string())
        .await
        .expect_err("unknown session is idle");
    assert_eq!(unknown, "No turn is running in this session.");
    let malformed = runtime
        .cancel_session_turn("not-a-uuid")
        .await
        .expect_err("malformed session id");
    assert!(malformed.contains("invalid session id"), "{malformed}");

    // B was never cancelled: it completes normally with its own transcript.
    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // A is already stopped: the idle race is a clean per-session error and is
    // idempotent (calling again changes nothing).
    let idle = runtime
        .cancel_session_turn(&session_a.id.to_string())
        .await
        .expect_err("already stopped session is idle");
    assert_eq!(idle, "No turn is running in this session.");
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert_eq!(assistant_prose(&b.messages), "B concurrent answer");
    assert!(has_user_text(&b.messages, "slow prompt B"));
    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert!(has_user_text(&a.messages, "slow prompt A"));
    assert!(!has_user_text(&a.messages, "slow prompt B"));
    assert!(
        !assistant_prose(&a.messages).contains("A slow answer"),
        "cancelled A never persisted its final answer"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T78: `steer_session_prompt` steers the running turn of a hidden session
/// without switching the display; T55 validation, caps and batch injection are
/// reused on the target runner and the steer lands in the target transcript.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steer_session_prompt_reaches_a_background_turn_and_reuses_t55_validation() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("steer-background.txt", "bg\n")),
        ScriptedTurn::new(text_turn("STEER_OK")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;

    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("write the background file")
        .await
        .expect("A prompt accepted");
    let request = wait_for_pending_permission(&runtime).await;

    // Display B (idle) while A's turn waits inside the write tool.
    let viewed_b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    assert!(!viewed_b.busy);
    assert_eq!(viewed_b.running_session_ids, vec![session_a.id.to_string()]);

    // Idle / unknown / malformed targets are clean per-session errors.
    let idle = runtime
        .steer_session_prompt(&session_b.id.to_string(), "wrong thread")
        .await
        .expect_err("idle target refused");
    assert_eq!(idle, "No turn is running in this session.");
    let unknown = runtime
        .steer_session_prompt(&Uuid::new_v4().to_string(), "unknown target")
        .await
        .expect_err("unknown target refused");
    assert_eq!(unknown, "No turn is running in this session.");
    let malformed = runtime
        .steer_session_prompt("not-a-uuid", "x")
        .await
        .expect_err("malformed id");
    assert!(malformed.contains("invalid session id"), "{malformed}");

    // T55 validation + pending cap are enforced by A's own runner.
    let empty = runtime
        .steer_session_prompt(&session_a.id.to_string(), "  \n\t ")
        .await
        .expect_err("whitespace steer refused");
    assert_eq!(empty, "Prompt cannot be empty.");
    let long = runtime
        .steer_session_prompt(
            &session_a.id.to_string(),
            format!("{}x", "x".repeat(50_000)).as_str(),
        )
        .await
        .expect_err("over-long steer refused");
    assert_eq!(long, "Prompt is too long to steer.");
    for index in 0..5 {
        let receipt = runtime
            .steer_session_prompt(
                &session_a.id.to_string(),
                &format!("background steer {index}"),
            )
            .await
            .unwrap_or_else(|error| panic!("background steer {index} accepted: {error}"));
        assert_eq!(receipt.session_id, session_a.id);
        assert_ne!(receipt.message_id, Uuid::nil());
    }
    let full = runtime
        .steer_session_prompt(&session_a.id.to_string(), "one steer too many")
        .await
        .expect_err("pending cap reached");
    assert_eq!(
        full,
        "Too many steers are already waiting for the next step (max 5)."
    );
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::SteerInjected { session_id, .. } if *session_id == session_a.id
        )),
        "nothing is injected while the tool is still waiting on permission"
    );

    // Allow the tool: the five steers are injected at the next step boundary
    // on A's runner; the displayed B is never switched or touched.
    assert!(runtime
        .reply_permission(&request.id.to_string(), PermissionDecision::Allow)
        .await
        .expect("allow background write"));
    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    match finished {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 2, "tool step + steered continuation step");
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_b.id),
        "background steering never switched the displayed session"
    );
    assert!(!idle.busy);
    assert!(idle.messages.is_empty(), "displayed B stays untouched");

    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert!(
        b.messages.is_empty(),
        "B transcript never receives A's steers"
    );
    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert_eq!(assistant_prose(&a.messages), "STEER_OK");
    for index in 0..5 {
        assert!(
            has_user_text(&a.messages, &format!("background steer {index}")),
            "steer {index} persisted in A"
        );
    }
    assert!(!has_user_text(&a.messages, "one steer too many"));
    let injected = sink
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                AgentEvent::SteerInjected { session_id, .. } if *session_id == session_a.id
            )
        })
        .count();
    assert_eq!(injected, 5, "all five buffered steers were announced");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T78: DB-only forks (classic + from-message) are allowed while turns in
/// other sessions run; they never cancel those turns and never mutate the
/// source. A running target/source session is refused cleanly, and the
/// returned snapshot keeps reporting the background running ids.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fork_from_message_and_classic_fork_allow_other_turns_and_refuse_busy_targets() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(text_turn("first answer")),
        ScriptedTurn::delayed(text_turn("B slow answer"), Duration::from_millis(3200)),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;

    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("first prompt")
        .await
        .expect("A prompt accepted");
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    let anchor = a.messages[0].id;
    assert_eq!(a.messages.len(), 2);

    // Start B's slow turn, capture its user prompt id, then display idle A.
    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    runtime
        .send_prompt("B slow prompt")
        .await
        .expect("B accepted");
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B while busy");
    let b_anchor = b.messages[0].id;
    let back_a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A while B runs");
    assert!(!back_a.busy);
    assert_eq!(back_a.running_session_ids, vec![session_b.id.to_string()]);

    // Classic whole-session fork of the running background target is refused
    // (no half-written transcript copy) and does not cancel it.
    let fork_busy = runtime
        .fork_session(Some(&session_b.id.to_string()))
        .await
        .expect_err("classic fork of a running target is refused");
    assert_eq!(
        fork_busy,
        "Turn is running in this session. Stop it first, then fork."
    );
    assert_eq!(runtime.running_turns_debug().await.len(), 1);

    // Classic fork of the idle displayed session is allowed while B runs.
    let classic = runtime
        .fork_session(None)
        .await
        .expect("classic fork while B runs");
    assert!(!classic.busy, "the displayed fork is idle");
    assert_eq!(classic.running_session_ids, vec![session_b.id.to_string()]);
    assert!(classic
        .session
        .as_ref()
        .is_some_and(|session| session.title.ends_with("(fork)")));
    assert_eq!(classic.messages.len(), 2);
    assert_eq!(assistant_prose(&classic.messages), "first answer");

    // Fork-from-message from idle A also succeeds while B keeps running; the
    // fork becomes displayed and the snapshot reports B as still running.
    let from_message = runtime
        .fork_session_from_message(&session_a.id.to_string(), &anchor.to_string())
        .await
        .expect("fork from message while B runs");
    assert!(!from_message.busy);
    assert_eq!(
        from_message.running_session_ids,
        vec![session_b.id.to_string()]
    );
    assert!(from_message
        .session
        .as_ref()
        .is_some_and(|session| session.title.ends_with("(fork)")));
    assert_eq!(from_message.messages.len(), 2);
    assert!(!from_message.messages.iter().any(|message| {
        message
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Text { text } if text.contains("B slow")))
    }));

    // A running target is refused even though the displayed session is idle.
    let target_busy = runtime
        .fork_session_from_message(&session_b.id.to_string(), &b_anchor.to_string())
        .await
        .expect_err("running target fork-from-message refused");
    assert_eq!(target_busy, "Turn is running. Stop it first, then fork.");
    // Source A is untouched and B was never cancelled.
    let a_after = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A after forks");
    assert_eq!(a_after.messages.len(), 2);
    assert_eq!(assistant_prose(&a_after.messages), "first answer");
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished {
                session_id,
                reason: TurnStopReason::Cancelled,
                ..
            } if *session_id == session_b.id
        )),
        "forking never cancelled the concurrent turn"
    );
    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_b,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    let b_after = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B after finish");
    assert_eq!(assistant_prose(&b_after.messages), "B slow answer");
    assert!(has_user_text(&b_after.messages, "B slow prompt"));

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T78: session import is allowed while turns in other sessions run (it is
/// DB-only for the workspace and switches only the display). The imported
/// session is idle and displayed; the background turn keeps running on its own
/// runtime and finishes normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_session_is_allowed_while_another_sessions_turn_runs() {
    let provider = MockProvider::start(vec![ScriptedTurn::delayed(
        text_turn("A background answer"),
        Duration::from_millis(2200),
    )])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    let session_a = runtime.new_session().await.expect("A").session;
    let session_b = runtime.new_session().await.expect("B").session;
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("A slow prompt")
        .await
        .expect("A accepted");
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;

    // Display idle B while A's turn keeps running in the same workspace.
    let viewed_b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    assert!(!viewed_b.busy);
    assert_eq!(viewed_b.running_session_ids, vec![session_a.id.to_string()]);

    let payload = json!({
        "session": { "title": "Imported while running", "mode": "build" },
        "workspace_path": "/elsewhere",
        "messages": [{ "role": "user", "parts": [{ "type": "text", "text": "imported while busy" }] }]
    })
    .to_string();
    let snapshot = runtime
        .import_session_json(&payload)
        .await
        .expect("import while another session runs");
    assert_eq!(
        snapshot
            .session
            .as_ref()
            .map(|session| session.title.as_str()),
        Some("Imported while running")
    );
    assert!(!snapshot.busy, "the imported displayed session is idle");
    assert_eq!(snapshot.running_session_ids, vec![session_a.id.to_string()]);
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(snapshot.sessions.len(), 3);
    assert_eq!(
        runtime.running_turns_debug().await.len(),
        1,
        "the background turn was not cancelled or joined by import"
    );
    assert!(
        !sink.events().iter().any(|event| matches!(
            event,
            AgentEvent::TurnFinished { session_id, .. } if *session_id == session_a.id
        )),
        "A's turn was still in flight after the import returned"
    );

    let finished = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.title.as_str()),
        Some("Imported while running"),
        "the imported session stays displayed after the background finish"
    );
    let a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    assert!(has_user_text(&a.messages, "A slow prompt"));
    assert_eq!(assistant_prose(&a.messages), "A background answer");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T78: rewind/undo restore workspace files, so they are refused while any
/// running turn shares the displayed workspace (displayed or background) and
/// allowed while a turn runs only in another workspace. The other workspace's
/// turn keeps running and finishes normally; the rewind restores only its own
/// workspace.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rewind_and_undo_block_same_workspace_turns_but_allow_other_workspace_turns() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("rewind-policy.txt", "after edit\n")),
        ScriptedTurn::new(text_turn("edit done")),
        ScriptedTurn::delayed(
            text_turn("same workspace slow answer"),
            Duration::from_millis(2400),
        ),
        ScriptedTurn::delayed(
            text_turn("other workspace slow answer"),
            Duration::from_millis(2400),
        ),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;
    fixture.write_workspace_file("rewind-policy.txt", "before edit\n");

    // Session C lives in another workspace (created before the edit).
    let other_workspace = fixture.add_workspace("rewind-policy-other");
    runtime
        .open_workspace(&other_workspace.to_string_lossy())
        .await
        .expect("open other workspace");
    let session_c = runtime.new_session().await.expect("session C").session;
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("back to workspace one");
    let session_a = runtime.new_session().await.expect("session A").session;
    let session_b = runtime.new_session().await.expect("session B").session;

    // A edits the file once (pre-edit snapshot captured), then returns idle.
    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    let edited = drive_write_turn(
        &runtime,
        &sink,
        "edit the rewind policy file",
        "rewind-policy.txt",
        "after edit\n",
    )
    .await;
    assert_eq!(edited, session_a.id);
    assert_eq!(
        fixture.read_workspace_file("rewind-policy.txt"),
        "after edit\n"
    );
    let a_before = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A");
    let anchor = a_before.messages[0].id;
    let messages_before_rewind = a_before.messages.len();

    // B runs a slow turn in the SAME workspace while A is displayed idle.
    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B");
    runtime
        .send_prompt("same workspace slow turn")
        .await
        .expect("B accepted");
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    let a_idle = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display idle A while B runs");
    assert!(!a_idle.busy);
    assert_eq!(a_idle.running_session_ids, vec![session_b.id.to_string()]);

    let blocked_rewind = runtime
        .rewind_session_to_message(&session_a.id.to_string(), &anchor.to_string())
        .await
        .expect_err("same-workspace running turn blocks rewind");
    assert_eq!(
        blocked_rewind,
        "A turn is running in this workspace. Stop it first, then rewind."
    );
    let blocked_undo = runtime
        .undo_snapshot(Some(&session_a.id.to_string()))
        .await
        .expect_err("same-workspace running turn blocks undo");
    assert_eq!(
        blocked_undo,
        "cannot undo while a turn is running; cancel the turn first"
    );
    assert_eq!(
        fixture.read_workspace_file("rewind-policy.txt"),
        "after edit\n",
        "refused rewind/undo never touched the workspace"
    );
    let unchanged = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("load A after refusals");
    assert_eq!(unchanged.messages.len(), messages_before_rewind);
    assert_eq!(
        runtime.list_sessions().await.expect("sessions").len(),
        2,
        "refusals created nothing in the displayed workspace (A and B only; C is in the other workspace)"
    );

    // Targeted Stop frees the workspace; B is cancelled without cancelling A.
    assert!(runtime
        .cancel_session_turn(&session_b.id.to_string())
        .await
        .expect("stop B"));
    let b_finished = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        b_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    wait_until_idle(&runtime, EVENT_TIMEOUT).await;

    // C runs a slow turn in ANOTHER workspace; display idle A in workspace one.
    runtime
        .load_session(&session_c.id.to_string())
        .await
        .expect("display C in other workspace");
    runtime
        .send_prompt("other workspace slow turn")
        .await
        .expect("C accepted");
    wait_for_turn_requests(&provider, 4, EVENT_TIMEOUT).await;
    let a_again = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A while C runs in another workspace");
    assert!(!a_again.busy);
    assert_eq!(a_again.running_session_ids, vec![session_c.id.to_string()]);

    // Rewind A is allowed: C's turn lives in another workspace with its own
    // snapshot manager and files, so it is not disturbed.
    let rewound = runtime
        .rewind_session_to_message(&session_a.id.to_string(), &anchor.to_string())
        .await
        .expect("rewind allowed while another workspace's turn runs");
    assert_eq!(
        rewound.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    assert!(!rewound.busy);
    assert_eq!(rewound.running_session_ids, vec![session_c.id.to_string()]);
    assert!(rewound.messages.is_empty(), "A's first turn was removed");
    assert_eq!(
        fixture.read_workspace_file("rewind-policy.txt"),
        "before edit\n",
        "rewind restored workspace one to the turn start"
    );
    let still_running = runtime.running_turns_debug().await;
    assert_eq!(
        still_running.len(),
        1,
        "only C keeps running: {still_running:?}"
    );
    assert_eq!(still_running[0].0, session_c.id);

    let c_finished = wait_for_turn_finished(&sink, session_c.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        c_finished,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Completed,
            ..
        }
    ));
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_a.id)
    );
    let c_after = runtime
        .load_session(&session_c.id.to_string())
        .await
        .expect("load C after finish");
    assert!(has_user_text(
        &c_after.messages,
        "other workspace slow turn"
    ));
    assert_eq!(
        assistant_prose(&c_after.messages),
        "other workspace slow answer"
    );

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T78: targeted Stop/Steer address a session by id regardless of which
/// workspace owns the turn or which session is displayed. A hidden turn in
/// another workspace is cancelled/steered without switching the display and
/// without touching the displayed workspace's idle session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn targeted_cancel_and_steer_work_across_workspaces() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::delayed(
            text_turn("A cross-workspace answer"),
            Duration::from_millis(2400),
        ),
        ScriptedTurn::delayed(
            text_turn("B first-step answer"),
            Duration::from_millis(1500),
        ),
        ScriptedTurn::new(text_turn("STEER_OK")),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let (runtime, sink) = start_runtime(&fixture).await;

    // Session B lives in another workspace; A is in the original workspace.
    let other_workspace = fixture.add_workspace("t78-workspace-other");
    runtime
        .open_workspace(&other_workspace.to_string_lossy())
        .await
        .expect("open other workspace");
    let session_b = runtime.new_session().await.expect("session B").session;
    runtime
        .open_workspace(&fixture.workspace.to_string_lossy())
        .await
        .expect("back to workspace one");
    let session_a = runtime.new_session().await.expect("session A").session;

    runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A");
    runtime
        .send_prompt("A cross-workspace slow turn")
        .await
        .expect("A accepted");
    wait_for_turn_requests(&provider, 1, EVENT_TIMEOUT).await;
    runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("display B in other workspace");
    runtime
        .send_prompt("B cross-workspace slow turn")
        .await
        .expect("B accepted");
    wait_for_turn_requests(&provider, 2, EVENT_TIMEOUT).await;
    assert_eq!(runtime.running_turns_debug().await.len(), 2);

    // A is hidden in another workspace: targeted Stop cancels it; B keeps going.
    assert!(runtime
        .cancel_session_turn(&session_a.id.to_string())
        .await
        .expect("stop hidden cross-workspace A"));
    let finished_a = wait_for_turn_finished(&sink, session_a.id, EVENT_TIMEOUT).await;
    assert!(matches!(
        finished_a,
        AgentEvent::TurnFinished {
            reason: TurnStopReason::Cancelled,
            ..
        }
    ));
    let running = runtime.running_turns_debug().await;
    assert_eq!(running.len(), 1, "only B keeps running");
    assert_eq!(running[0].0, session_b.id);

    // Display workspace-one A (idle) while B keeps running in workspace two,
    // then steer B by id: accepted while hidden and injected into B's next step.
    let viewed_a = runtime
        .load_session(&session_a.id.to_string())
        .await
        .expect("display A while B runs in workspace two");
    assert!(!viewed_a.busy);
    assert_eq!(viewed_a.running_session_ids, vec![session_b.id.to_string()]);
    let receipt = runtime
        .steer_session_prompt(&session_b.id.to_string(), "cross-workspace steer")
        .await
        .expect("steer hidden cross-workspace B");
    assert_eq!(receipt.session_id, session_b.id);
    assert_ne!(receipt.message_id, Uuid::nil());
    let finished_b = wait_for_turn_finished(&sink, session_b.id, EVENT_TIMEOUT).await;
    match finished_b {
        AgentEvent::TurnFinished { steps, reason, .. } => {
            assert_eq!(steps, 2, "B's delayed step + steered continuation step");
            assert_eq!(reason, TurnStopReason::Completed);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert_eq!(
        idle.session.as_ref().map(|session| session.id),
        Some(session_a.id),
        "targeted Stop/Steer never switched the display away from workspace one"
    );
    assert!(
        idle.workspace_path.ends_with("/workspace"),
        "display stays on the original workspace: {}",
        idle.workspace_path
    );
    assert!(has_user_text(&idle.messages, "A cross-workspace slow turn"));
    assert!(
        !assistant_prose(&idle.messages).contains("A cross-workspace answer"),
        "cancelled A never persisted its final answer"
    );

    let b = runtime
        .load_session(&session_b.id.to_string())
        .await
        .expect("load B");
    assert!(has_user_text(&b.messages, "B cross-workspace slow turn"));
    assert!(has_user_text(&b.messages, "cross-workspace steer"));
    let b_prose = assistant_prose(&b.messages);
    assert!(b_prose.starts_with("B first-step answer"), "{b_prose}");
    assert!(b_prose.ends_with("STEER_OK"), "{b_prose}");

    runtime.shutdown().await;
    provider.shutdown().await;
}

/// T78 IPC wire: `cancel_turn` accepts an optional camelCase `sessionId`,
/// `steer_prompt` accepts an optional `sessionId`, and the dedicated
/// `stop_session_turn { sessionId }` / `steer_session_prompt { sessionId,
/// prompt }` commands are registered. Background stop/steer target only the
/// named turn; legacy payloads without `sessionId` keep working.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn targeted_stop_and_steer_commands_round_trip_through_mock_tauri_ipc() {
    let provider = MockProvider::start(vec![
        ScriptedTurn::new(write_tool_turn("ipc-targeted.txt", "via targeted ipc\n")),
        ScriptedTurn::new(text_turn("IPC_STEER_OK")),
        ScriptedTurn::delayed(text_turn("IPC B slow answer"), Duration::from_millis(2400)),
        ScriptedTurn::delayed(text_turn("IPC C slow answer"), Duration::from_millis(2400)),
    ])
    .await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let app = crate::with_commands(mock_builder())
        .build(mock_context_with_updater_plugin())
        .expect("build mock Tauri application");
    let captured: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let listener_captured = Arc::clone(&captured);
    app.listen(crate::AGENT_EVENT_NAME, move |event| {
        if let Ok(value) = serde_json::from_str::<Value>(event.payload()) {
            match listener_captured.lock() {
                Ok(mut guard) => guard.push(value),
                Err(poisoned) => poisoned.into_inner().push(value),
            }
        }
    });
    let sink: Arc<dyn EventSink> = Arc::new(TauriEventSink::new(app.handle().clone()));
    let runtime = Arc::new(AppRuntime::start(fixture.options(), sink).await);
    app.manage(Arc::clone(&runtime));
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .expect("create mock webview");

    let session_a = invoke_ipc(&webview, "new_session", json!({})).expect("new_session A")
        ["session"]["id"]
        .as_str()
        .expect("A id")
        .to_owned();
    let session_b = invoke_ipc(&webview, "new_session", json!({})).expect("new_session B")
        ["session"]["id"]
        .as_str()
        .expect("B id")
        .to_owned();
    let session_c = invoke_ipc(&webview, "new_session", json!({})).expect("new_session C")
        ["session"]["id"]
        .as_str()
        .expect("C id")
        .to_owned();

    // A's turn blocks on the write permission; display B and steer A through
    // the dedicated command with camelCase sessionId.
    invoke_ipc(&webview, "load_session", json!({"sessionId": session_a}))
        .expect("load_session A IPC");
    invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "write the targeted IPC file"}),
    )
    .expect("send_prompt A IPC");
    let requested = wait_for_captured_event(
        &captured,
        |event| event["type"] == "permission_requested",
        EVENT_TIMEOUT,
    )
    .await;
    let request_id = requested["request"]["id"]
        .as_str()
        .expect("permission request id")
        .to_owned();
    let viewed_b = invoke_ipc(&webview, "load_session", json!({"sessionId": session_b}))
        .expect("load_session B while A runs IPC");
    assert_eq!(viewed_b["running_session_ids"], json!([session_a]));
    assert_eq!(viewed_b["busy"], false);

    let steered = invoke_ipc(
        &webview,
        "steer_session_prompt",
        json!({"sessionId": session_a, "prompt": "IPC background steer"}),
    )
    .expect("steer_session_prompt IPC ok");
    assert_eq!(steered["session_id"], session_a.as_str());
    assert!(steered["message_id"].is_string());
    let legacy_steer = invoke_ipc(
        &webview,
        "steer_prompt",
        json!({"prompt": "IPC optional sessionId steer", "sessionId": session_a}),
    )
    .expect("steer_prompt optional sessionId IPC ok");
    assert_eq!(legacy_steer["session_id"], session_a.as_str());
    let idle_steer = invoke_ipc(
        &webview,
        "steer_session_prompt",
        json!({"sessionId": session_b, "prompt": "wrong thread"}),
    )
    .expect_err("idle target steer must reject");
    assert_eq!(idle_steer, "No turn is running in this session.");
    let idle_steer_legacy = invoke_ipc(
        &webview,
        "steer_prompt",
        json!({"prompt": "wrong thread", "sessionId": session_b}),
    )
    .expect_err("idle optional-sessionId steer must reject");
    assert_eq!(idle_steer_legacy, "No turn is running in this session.");

    // Allow A's write; the two steers are injected into A while B stays shown.
    let allowed = invoke_ipc(
        &webview,
        "reply_permission",
        json!({"requestId": request_id, "decision": "allow"}),
    )
    .expect("reply_permission IPC");
    assert_eq!(allowed, true);
    let a_finished = wait_for_captured_event(
        &captured,
        |event| event["type"] == "turn_finished" && event["session_id"] == session_a,
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(a_finished["reason"], "completed");
    let boot_after_a = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap IPC");
    assert_eq!(
        boot_after_a["session"]["id"], session_b,
        "background steer never switched the display"
    );
    assert!(boot_after_a["messages"]
        .as_array()
        .is_some_and(|messages| messages.is_empty()));
    let viewed_a = invoke_ipc(&webview, "load_session", json!({"sessionId": session_a}))
        .expect("load_session A after steer");
    let a_messages = viewed_a["messages"].as_array().expect("A messages");
    assert!(a_messages.iter().any(|message| {
        message["parts"].as_array().is_some_and(|parts| {
            parts
                .iter()
                .any(|part| part["type"] == "text" && part["text"] == "IPC background steer")
        })
    }));
    assert!(a_messages.iter().any(|message| {
        message["parts"].as_array().is_some_and(|parts| {
            parts.iter().any(|part| {
                part["type"] == "text" && part["text"] == "IPC optional sessionId steer"
            })
        })
    }));

    // Two concurrent background turns (B and C), displayed A. Stop B through
    // the optional `cancel_turn { sessionId }` wire; C keeps running. Then stop
    // C through the dedicated `stop_session_turn` command.
    let idle = wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    assert!(!idle.busy);
    invoke_ipc(&webview, "load_session", json!({"sessionId": session_b})).expect("load_session B");
    invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "IPC B slow prompt"}),
    )
    .expect("send_prompt B IPC");
    wait_for_turn_requests(&provider, 3, EVENT_TIMEOUT).await;
    invoke_ipc(&webview, "load_session", json!({"sessionId": session_c})).expect("load_session C");
    invoke_ipc(
        &webview,
        "send_prompt",
        json!({"prompt": "IPC C slow prompt"}),
    )
    .expect("send_prompt C IPC");
    wait_for_turn_requests(&provider, 4, EVENT_TIMEOUT).await;
    let boot_running = invoke_ipc(&webview, "bootstrap", json!({})).expect("bootstrap two runs");
    let mut running_ids: Vec<String> = boot_running["running_session_ids"]
        .as_array()
        .expect("running ids")
        .iter()
        .map(|value| value.as_str().expect("id string").to_owned())
        .collect();
    running_ids.sort();
    let mut expected = vec![session_b.clone(), session_c.clone()];
    expected.sort();
    assert_eq!(running_ids, expected);

    let cancelled_b = invoke_ipc(&webview, "cancel_turn", json!({"sessionId": session_b}))
        .expect("cancel_turn optional sessionId IPC ok");
    assert_eq!(cancelled_b, true);
    let b_finished = wait_for_captured_event(
        &captured,
        |event| event["type"] == "turn_finished" && event["session_id"] == session_b,
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(b_finished["reason"], "cancelled");
    let c_still_running = runtime.running_turns_debug().await;
    assert_eq!(c_still_running.len(), 1, "C must keep running");
    assert_eq!(c_still_running[0].0.to_string(), session_c);
    let stopped_c = invoke_ipc(
        &webview,
        "stop_session_turn",
        json!({"sessionId": session_c}),
    )
    .expect("stop_session_turn IPC ok");
    assert_eq!(stopped_c, true);
    let c_finished = wait_for_captured_event(
        &captured,
        |event| event["type"] == "turn_finished" && event["session_id"] == session_c,
        EVENT_TIMEOUT,
    )
    .await;
    assert_eq!(c_finished["reason"], "cancelled");

    // Idle/malformed targets are clean errors on every wire variant; the
    // legacy `cancel_turn {}` payload (no sessionId) is still accepted.
    let idle_stop = invoke_ipc(
        &webview,
        "stop_session_turn",
        json!({"sessionId": session_b}),
    )
    .expect_err("idle stop_session_turn rejects");
    assert_eq!(idle_stop, "No turn is running in this session.");
    let idle_optional = invoke_ipc(&webview, "cancel_turn", json!({"sessionId": session_a}))
        .expect_err("idle optional-sessionId cancel_turn rejects");
    assert_eq!(idle_optional, "No turn is running in this session.");
    let malformed_stop = invoke_ipc(
        &webview,
        "stop_session_turn",
        json!({"sessionId": "not-a-uuid"}),
    )
    .expect_err("malformed stop_session_turn rejects");
    assert!(
        malformed_stop
            .as_str()
            .is_some_and(|message| message.contains("invalid session id")),
        "{malformed_stop}"
    );
    let legacy_cancel = invoke_ipc(&webview, "cancel_turn", json!({}))
        .expect("legacy cancel_turn without sessionId still works");
    assert_eq!(legacy_cancel, false);

    wait_until_idle(&runtime, EVENT_TIMEOUT).await;
    runtime.shutdown().await;
    provider.shutdown().await;
}
