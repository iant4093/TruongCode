//! T110 runtime/CLI tests for the built-in `websearch` tool.
//!
//! * `Runtime::build` (the shared TUI/CLI/desktop tool registry) registers
//!   `websearch` as a read-only `Webfetch` tool; it appears in the main
//!   toolset, in Plan and Explore read-only sets, and in custom-agent
//!   `tools` allowlists.
//! * The real `opencode-rs` binary runs scripted turns whose provider calls
//!   `websearch` against loopback Tavily/Exa fixtures (endpoints redirected
//!   only through the documented QA env overrides). Coverage: keyless Tavily
//!   → 429 → Exa fallback, project/global env-secret-store keys overriding
//!   process env, `--yes` permission auto-allow, non-interactive denial before
//!   any network, and a custom agent `webfetch: deny` map blocking the tool.
//!
//! All state is in private temp roots; the provider is the shared replay
//! cassette server; no real network or real API keys are touched.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use opencode_core::event::AgentEvent;
use opencode_core::mode::AgentMode;
use opencode_core::permission::PermissionAction;
use opencode_integrations::config::ConfigPaths;
use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore};
use opencode_tui::runtime::{canonicalize_workspace, Runtime, RuntimeOptions};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command as TokioCommand;
use tokio::task::JoinHandle;

use support::MockCassetteServer;

const TEST_MODEL: &str = "test-model";

// ---------------------------------------------------------------------------
// TUI/CLI test environment
// ---------------------------------------------------------------------------

struct TuiEnv {
    _root: TempDir,
    workspace: PathBuf,
    config_home: PathBuf,
    data_home: PathBuf,
    state_home: PathBuf,
    home: PathBuf,
    models_path: PathBuf,
    paths: ConfigPaths,
}

impl TuiEnv {
    fn new() -> Self {
        let root = TempDir::new().expect("temp root");
        let workspace = root.path().join("workspace");
        let config_home = root.path().join("config-home");
        let data_home = root.path().join("data-home");
        let state_home = root.path().join("state-home");
        let home = root.path().join("home");
        for dir in [&workspace, &config_home, &data_home, &state_home, &home] {
            fs::create_dir_all(dir).expect("temp dir");
        }
        let workspace = canonicalize_workspace(&workspace).expect("canonical workspace");
        let models_path = root.path().join("models.toml");
        let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
            .with_model_catalog(&models_path);
        paths
            .auth_store()
            .save_api_key("anthropic", "tui-websearch-test-key")
            .expect("seed temp auth");
        Self {
            _root: root,
            workspace,
            config_home,
            data_home,
            state_home,
            home,
            models_path,
            paths,
        }
    }

    fn write_models(&self, base_url: &str) {
        let base = base_url.trim_end_matches('/');
        fs::write(
            &self.models_path,
            format!(
                "[[providers]]\n\
                 id = \"anthropic\"\n\
                 kind = \"anthropic\"\n\
                 base_url = \"{base}\"\n\
                 api_key_env = \"ANTHROPIC_API_KEY\"\n\n\
                 [[models]]\n\
                 id = \"{TEST_MODEL}\"\n\
                 provider = \"anthropic\"\n\
                 context_window = 200000\n\
                 max_output = 16384\n\
                 supports_thinking = false\n\
                 supports_caching = false\n\
                 input_cost_per_mtok = 1.0\n\
                 output_cost_per_mtok = 2.0\n"
            ),
        )
        .expect("write models.toml");
        fs::write(
            self.workspace.join("opencode.toml"),
            format!(
                "default_model = \"{TEST_MODEL}\"\n\n\
                 [agents.build]\nmodel = \"{TEST_MODEL}\"\n\n\
                 [agents.plan]\nmodel = \"{TEST_MODEL}\"\n\n\
                 [agents.explore]\nmodel = \"{TEST_MODEL}\"\n"
            ),
        )
        .expect("write project config");
    }

    fn write_project_agent(&self, name: &str, content: &str) {
        fs::create_dir_all(&self.paths.project_agents_dir).expect("create agents dir");
        fs::write(
            self.paths.project_agents_dir.join(format!("{name}.md")),
            content,
        )
        .expect("write project agent");
    }

    fn store(&self) -> EnvSecretStore {
        EnvSecretStore::from_paths(&self.paths)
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
            .env("OPENCODE_RS_MODELS", &self.models_path)
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .env_remove("TAVILY_API_KEY")
            .env_remove("EXA_API_KEY")
            .env_remove("TRUONGCODE_WEBSEARCH_TAVILY_URL")
            .env_remove("TRUONGCODE_WEBSEARCH_EXA_URL")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn run_cli(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut command = self.command(args);
        for (name, value) in extra_env {
            command.env(name, value);
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = command.spawn().expect("spawn opencode-rs");
        tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
            .await
            .expect("opencode-rs did not time out")
            .expect("wait for opencode-rs")
    }

    async fn build_runtime(&self, mode: AgentMode) -> Runtime {
        Runtime::build(
            RuntimeOptions::new(self.workspace.clone())
                .with_paths(self.paths.clone())
                .with_state_root(self.state_home.clone())
                .with_mode(mode),
        )
        .await
        .expect("build TUI runtime")
    }
}

fn stdout_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn parse_events(stdout: &str) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    for (index, line) in stdout.lines().enumerate() {
        assert!(
            !line.trim().is_empty(),
            "--json stdout must not contain blank lines (line {})",
            index + 1
        );
        let event: AgentEvent = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!(
                "--json stdout line {} is not a valid AgentEvent: {error}\nline: {line}",
                index + 1
            )
        });
        events.push(event);
    }
    assert!(!events.is_empty(), "expected at least one AgentEvent");
    events
}

fn assistant_text(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::TextDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect()
}

fn runner_tool_names(runner: &opencode_core::agent::AgentRunner) -> Vec<String> {
    runner
        .config()
        .tools
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect()
}

fn write_tool_cassette(path: &Path, query: &str, final_text: &str, repeats: usize) {
    let event = |name: &str, data: Value| format!("event: {name}\ndata: {data}\n\n");
    let arguments = json!({"query": query}).to_string();
    let mut lines = Vec::new();
    for index in 0..repeats {
        let tool_frames = vec![
            event(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": format!("msg_websearch_{index}_tool"),
                        "type": "message",
                        "role": "assistant",
                        "model": TEST_MODEL,
                        "content": [],
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": {"input_tokens": 20, "output_tokens": 1}
                    }
                }),
            ),
            event(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {
                        "type": "tool_use",
                        "id": format!("toolu_websearch_{index}"),
                        "name": "websearch",
                        "input": {}
                    }
                }),
            ),
            event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "input_json_delta", "partial_json": arguments}
                }),
            ),
            event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            event(
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "tool_use", "stop_sequence": null},
                    "usage": {"output_tokens": 9}
                }),
            ),
            event("message_stop", json!({"type": "message_stop"})),
        ];
        let text_frames = vec![
            event(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": format!("msg_websearch_{index}_text"),
                        "type": "message",
                        "role": "assistant",
                        "model": TEST_MODEL,
                        "content": [],
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": {"input_tokens": 30, "output_tokens": 1}
                    }
                }),
            ),
            event(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "text", "text": ""}
                }),
            ),
            event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "text_delta", "text": final_text}
                }),
            ),
            event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            event(
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                    "usage": {"output_tokens": 5}
                }),
            ),
            event("message_stop", json!({"type": "message_stop"})),
        ];
        lines.push(json!({"status": 200, "headers": {}, "sse_frames": tool_frames}).to_string());
        lines.push(json!({"status": 200, "headers": {}, "sse_frames": text_frames}).to_string());
    }
    fs::write(path, format!("{}\n", lines.join("\n"))).expect("write websearch cassette");
}

// ---------------------------------------------------------------------------
// Loopback search fixture server (fixed reply, records every request)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct Reply {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Reply {
    fn json(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into(),
        }
    }

    fn sse(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            content_type: "text/event-stream",
            body: body.into(),
        }
    }
}

#[derive(Debug, Clone)]
struct SearchRequest {
    method: String,
    path: String,
    headers: std::collections::BTreeMap<String, String>,
    body: String,
}

impl SearchRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).expect("search request body is JSON")
    }
}

struct SearchServer {
    base_url: String,
    requests: Arc<Mutex<Vec<SearchRequest>>>,
    handle: JoinHandle<()>,
}

impl SearchServer {
    async fn start(reply: Reply) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind search mock");
        let address = listener.local_addr().expect("search mock address");
        let requests: Arc<Mutex<Vec<SearchRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                if let Some(request) = read_search_request(&mut stream).await {
                    log.lock().unwrap().push(request);
                }
                let reason = match reply.status {
                    200 => "OK",
                    401 => "Unauthorized",
                    429 => "Too Many Requests",
                    500 => "Internal Server Error",
                    503 => "Service Unavailable",
                    _ => "Status",
                };
                let head = format!(
                    "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.status,
                    reply.content_type,
                    reply.body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&reply.body).await;
                let _ = stream.shutdown().await;
            }
        });
        Self {
            base_url: format!("http://{address}"),
            requests,
            handle,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn requests(&self) -> Vec<SearchRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn request_count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn shutdown(&self) {
        self.handle.abort();
    }
}

async fn read_search_request(stream: &mut tokio::net::TcpStream) -> Option<SearchRequest> {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break position;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > 256 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.lines();
    let mut parts = lines.next().unwrap_or_default().split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut headers = std::collections::BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while buffer.len() < body_start + length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body_end = (body_start + length).min(buffer.len());
    let body = String::from_utf8_lossy(&buffer[body_start..body_end]).into_owned();
    Some(SearchRequest {
        method,
        path,
        headers,
        body,
    })
}

fn tavily_ok() -> Reply {
    Reply::json(
        200,
        json!({
            "query": "q",
            "results": [{
                "url": "https://opencode.ai/",
                "title": "OpenCode — open source AI coding agent",
                "content": "OpenCode is an open source AI coding agent."
            }]
        })
        .to_string(),
    )
}

fn exa_ok() -> Reply {
    let text = "URL: https://opencode.ai\r\nTitle: OpenCode\r\nPublished: 2026-01-15\r\nHighlights:\r\nOpenCode is an open source AI coding agent for the terminal.";
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {"content": [{"type": "text", "text": text}]}
    });
    Reply::sse(format!("event: message\ndata: {message}\n\n"))
}

fn assert_tool_completed(events: &[AgentEvent], name: &str) -> (String, bool, Value) {
    let started = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallStarted {
                name: started_name,
                arguments,
                ..
            } if started_name == name => Some(arguments.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no ToolCallStarted for `{name}`: {events:?}"));
    let (output, is_error) = events
        .iter()
        .find_map(|event| match event {
            AgentEvent::ToolCallCompleted {
                name: completed_name,
                output,
                is_error,
                ..
            } if completed_name == name => Some((output.clone(), *is_error)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no ToolCallCompleted for `{name}`: {events:?}"));
    (output, is_error, started)
}

// ---------------------------------------------------------------------------
// Runtime registration / read-only sets / allowlists
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_registers_websearch_for_build_plan_explore_and_agent_allowlists() {
    let env = TuiEnv::new();
    env.write_models("http://127.0.0.1:9");
    env.write_project_agent(
        "coach",
        "---\ndescription: Coach\nmode: primary\ntools: read, websearch\n---\nCOACH_WEBSEARCH_PROMPT\n",
    );

    let runtime = env.build_runtime(AgentMode::Build).await;
    let names: Vec<&str> = runtime.tools.iter().map(|tool| tool.name()).collect();
    let webfetch_at = names
        .iter()
        .position(|name| *name == "webfetch")
        .expect("webfetch registered");
    let websearch_at = names
        .iter()
        .position(|name| *name == "websearch")
        .expect("websearch registered in Runtime::build");
    let todowrite_at = names
        .iter()
        .position(|name| *name == "todowrite")
        .expect("todowrite registered");
    assert_eq!(
        websearch_at,
        webfetch_at + 1,
        "websearch registers right after webfetch: {names:?}"
    );
    assert_eq!(todowrite_at, websearch_at + 1, "{names:?}");

    let tool = runtime
        .tools
        .iter()
        .find(|tool| tool.name() == "websearch")
        .expect("websearch tool");
    assert!(tool.is_read_only(), "websearch is read-only");
    assert_eq!(tool.permission_action(), Some(PermissionAction::Webfetch));
    assert_eq!(tool.definition().name, "websearch");
    assert_eq!(tool.definition().parameters["required"], json!(["query"]));

    let session = runtime.create_session().expect("create session");
    let main_runner = runtime.runner_for(&session);
    let main_names = runner_tool_names(&main_runner);
    assert!(
        main_names.iter().any(|name| name == "websearch"),
        "the main runner advertises websearch: {main_names:?}"
    );

    // Explore: the read-only child runner built by `command_subtask_runner`
    // keeps websearch and excludes every mutating tool.
    let explore_runner = runtime
        .command_subtask_runner(&session, "explore", false)
        .expect("explore child runner");
    let explore_names = runner_tool_names(&explore_runner);
    assert!(
        explore_names.iter().any(|name| name == "websearch"),
        "Explore keeps the read-only websearch tool: {explore_names:?}"
    );
    for excluded in ["write", "edit", "apply_patch", "bash", "bash_kill"] {
        assert!(
            !explore_names.iter().any(|name| name == excluded),
            "Explore stays read-only (no `{excluded}`): {explore_names:?}"
        );
    }

    // Custom primary allowlist: `read, websearch` keeps exactly those tools
    // (and the allowlist can name the new built-in).
    let coach_runner = runtime.runner_for_agent(&session, Some("coach"));
    assert_eq!(runner_tool_names(&coach_runner), ["read", "websearch"]);
    runtime.shutdown().await;
    // Plan mode's advertised tools are filtered per request by the core
    // runner from `Tool::is_read_only()`; `run_plan_mode_with_model_override_is_read_only`
    // in `tests/cli.rs` asserts the exact Plan request list includes websearch.
}

// ---------------------------------------------------------------------------
// Real CLI turns against loopback search fixtures
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_turn_uses_keyless_websearch_falls_back_to_exa_and_cites_the_url() {
    let env = TuiEnv::new();
    let cassette = env._root.path().join("tavily_fallback_cassette.jsonl");
    let query = "opencode official website";
    let final_text = "The official OpenCode website is https://opencode.ai.";
    write_tool_cassette(&cassette, query, final_text, 1);
    let provider = MockCassetteServer::start(&cassette).await;
    env.write_models(provider.base_url());

    let tavily = SearchServer::start(Reply::json(429, r#"{"detail":"LEAKY_TAVILY_429"}"#)).await;
    let exa = SearchServer::start(exa_ok()).await;

    let output = env
        .run_cli(
            &[
                "run",
                "Use websearch to find the official OpenCode website; cite the URL.",
                "--yes",
                "--json",
            ],
            &[
                ("TRUONGCODE_WEBSEARCH_TAVILY_URL", &tavily.url("/search")),
                ("TRUONGCODE_WEBSEARCH_EXA_URL", &exa.url("/mcp")),
            ],
        )
        .await;
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "expected a completed turn\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );

    // The provider saw `websearch` in the tool schema.
    let provider_requests = provider.recorded_requests();
    assert_eq!(provider_requests.len(), 2, "tool step + final text step");
    assert_eq!(provider.request_count(), 2);
    assert_eq!(
        provider.remaining_turns(),
        0,
        "every cassette line of the scripted turn was consumed"
    );
    assert!(provider_requests[0]
        .header("content-type")
        .is_some_and(|value| value.contains("json")));
    assert_eq!(provider_requests[0].method, "POST");
    assert_eq!(provider_requests[0].path, "/v1/messages");
    let body = provider_requests[0].json();
    let tool_names: Vec<&str> = body["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(
        tool_names.contains(&"websearch"),
        "headless provider request advertises websearch: {tool_names:?}"
    );
    assert!(
        tool_names.contains(&"webfetch"),
        "existing webfetch remains advertised: {tool_names:?}"
    );

    // Tool lifecycle events and final answer.
    let events = parse_events(&stdout);
    let (tool_output, is_error, arguments) = assert_tool_completed(&events, "websearch");
    assert!(
        !is_error,
        "websearch tool result is not an error: {tool_output}"
    );
    assert_eq!(arguments, json!({"query": query}));
    assert!(
        tool_output.contains("Provider: Exa (fallback; Tavily: rate limited (HTTP 429))"),
        "tool result:\n{tool_output}"
    );
    assert!(
        tool_output.contains("1. OpenCode"),
        "tool result:\n{tool_output}"
    );
    assert!(tool_output.contains("URL: https://opencode.ai"));
    assert!(tool_output.contains("Snippet: OpenCode is an open source AI coding agent"));
    assert!(
        tool_output.contains("Untrusted web content:"),
        "untrusted framing missing:\n{tool_output}"
    );
    assert!(!tool_output.contains("LEAKY"));
    let answer = assistant_text(&events);
    assert!(
        answer.contains("https://opencode.ai"),
        "final answer cites the URL: {answer}"
    );

    // Keyless requests: no key material anywhere; Tavily got the keyless
    // header, Exa hit its fixed MCP path with no query key.
    for secret in [
        "LEAKY_TAVILY_429",
        "TAVILY_API_KEY",
        "EXA_API_KEY",
        "exaApiKey",
        "Authorization",
        "Bearer ",
    ] {
        assert!(
            !stdout.contains(secret) && !stderr.contains(secret),
            "CLI output leaked `{secret}`\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
    let tavily_requests = tavily.requests();
    assert_eq!(tavily_requests.len(), 1);
    assert_eq!(tavily_requests[0].method, "POST");
    assert_eq!(tavily_requests[0].path, "/search");
    assert_eq!(
        tavily_requests[0].header("x-tavily-access-mode"),
        Some("keyless")
    );
    assert_eq!(tavily_requests[0].header("authorization"), None);
    assert_eq!(tavily_requests[0].json()["query"], query);
    let exa_requests = exa.requests();
    assert_eq!(exa_requests.len(), 1);
    assert_eq!(exa_requests[0].method, "POST");
    assert_eq!(exa_requests[0].path, "/mcp");
    assert_eq!(exa_requests[0].header("authorization"), None);
    let exa_body = exa_requests[0].json();
    assert_eq!(exa_body["method"], "tools/call");
    assert_eq!(exa_body["params"]["name"], "web_search_exa");
    assert_eq!(
        exa_body["params"]["arguments"],
        json!({"query": query, "numResults": 8})
    );

    provider.shutdown().await;
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_turn_resolves_global_then_project_env_secret_store_keys_over_process_env() {
    let env = TuiEnv::new();
    let cassette = env._root.path().join("store_keys_cassette.jsonl");
    let query = "store key precedence";
    let final_text = "Store keys worked.";
    // Two runs: global-only store keys, then project overrides. Four turns.
    write_tool_cassette(&cassette, query, final_text, 2);
    let provider = MockCassetteServer::start(&cassette).await;
    env.write_models(provider.base_url());

    // Tavily always fails so the same run also proves the Exa key source.
    let tavily = SearchServer::start(Reply::json(500, "LEAKY_TAVILY_500")).await;
    let exa = SearchServer::start(exa_ok()).await;

    // Global scope first; process env has different keys and must lose.
    let store = env.store();
    store
        .set(
            &env.workspace,
            "TAVILY_API_KEY",
            "global-tavily-key",
            EnvSecretScope::Global,
        )
        .expect("global Tavily secret");
    store
        .set(
            &env.workspace,
            "EXA_API_KEY",
            "global-exa-key",
            EnvSecretScope::Global,
        )
        .expect("global Exa secret");
    let extra_env = [
        ("TAVILY_API_KEY", "env-tavily-key"),
        ("EXA_API_KEY", "env-exa-key"),
        ("TRUONGCODE_WEBSEARCH_TAVILY_URL", &tavily.url("/search")),
        ("TRUONGCODE_WEBSEARCH_EXA_URL", &exa.url("/mcp")),
    ];
    let output = env
        .run_cli(
            &[
                "run",
                "Use websearch for store precedence.",
                "--yes",
                "--json",
            ],
            &extra_env,
        )
        .await;
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "global-store turn\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let events = parse_events(&stdout);
    let (tool_output, is_error, _) = assert_tool_completed(&events, "websearch");
    assert!(!is_error, "{tool_output}");
    assert!(tool_output.contains("Provider: Exa (fallback; Tavily: returned HTTP 500)"));
    assert!(tool_output.contains("URL: https://opencode.ai"));
    assert!(!stdout.contains("global-tavily-key"));
    assert!(!stdout.contains("global-exa-key"));
    assert!(!stdout.contains("env-tavily-key"));
    assert!(!stdout.contains("env-exa-key"));
    assert!(!stderr.contains("env-tavily-key"));

    // The first process can start its detached session titler after
    // TurnFinished. Give the next invocation a fresh response queue so
    // that request can never claim its scripted tool call.
    provider.shutdown().await;
    let provider = MockCassetteServer::start(&cassette).await;
    env.write_models(provider.base_url());

    // Project scope overrides global (and process env) for both providers.
    store
        .set(
            &env.workspace,
            "TAVILY_API_KEY",
            "project-tavily-key",
            EnvSecretScope::Project,
        )
        .expect("project Tavily secret");
    store
        .set(
            &env.workspace,
            "EXA_API_KEY",
            "project-exa-key",
            EnvSecretScope::Project,
        )
        .expect("project Exa secret");
    let output = env
        .run_cli(
            &[
                "run",
                "Use websearch for store precedence.",
                "--yes",
                "--json",
            ],
            &extra_env,
        )
        .await;
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "project-store turn\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let events = parse_events(&stdout);
    let (tool_output, is_error, _) = assert_tool_completed(&events, "websearch");
    assert!(!is_error, "{tool_output}");
    assert!(tool_output.contains("Provider: Exa"));
    assert!(!stdout.contains("project-tavily-key"));
    assert!(!stdout.contains("project-exa-key"));
    assert!(!stderr.contains("project-exa-key"));

    let tavily_requests = tavily.requests();
    let exa_requests = exa.requests();
    assert_eq!(tavily_requests.len(), 2, "one Tavily attempt per run");
    assert_eq!(exa_requests.len(), 2, "one Exa fallback per run");
    // Run 1: global keys win over process env.
    assert_eq!(
        tavily_requests[0].header("authorization"),
        Some("Bearer global-tavily-key")
    );
    assert_eq!(tavily_requests[0].header("x-tavily-access-mode"), None);
    assert_eq!(exa_requests[0].path, "/mcp?exaApiKey=global-exa-key");
    assert_eq!(exa_requests[0].header("authorization"), None);
    // Run 2: project keys win over global and process env.
    assert_eq!(
        tavily_requests[1].header("authorization"),
        Some("Bearer project-tavily-key")
    );
    assert_eq!(exa_requests[1].path, "/mcp?exaApiKey=project-exa-key");
    // Keys never cross hosts and never appear in request bodies.
    for request in &tavily_requests {
        assert!(!request.path.contains("exaApiKey"));
        assert!(!request.body.contains("exa-key"));
    }
    for request in &exa_requests {
        assert!(!request.path.contains("tavily-key"));
        assert_eq!(request.header("authorization"), None);
        assert!(!request.body.contains("tavily-key"));
    }
    for output_text in [&stdout, &stderr] {
        for secret in [
            "global-tavily-key",
            "global-exa-key",
            "project-tavily-key",
            "project-exa-key",
            "env-tavily-key",
            "env-exa-key",
        ] {
            assert!(
                !output_text.contains(secret),
                "CLI output leaked `{secret}`"
            );
        }
    }

    provider.shutdown().await;
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_turn_without_yes_denies_websearch_before_any_network() {
    let env = TuiEnv::new();
    let cassette = env._root.path().join("denied_cassette.jsonl");
    let query = "denied query";
    write_tool_cassette(&cassette, query, "Search was not allowed.", 1);
    let provider = MockCassetteServer::start(&cassette).await;
    env.write_models(provider.base_url());

    let tavily = SearchServer::start(tavily_ok()).await;
    let exa = SearchServer::start(exa_ok()).await;
    let output = env
        .run_cli(
            &["run", "Search but do not ask me.", "--json"],
            &[
                ("TRUONGCODE_WEBSEARCH_TAVILY_URL", &tavily.url("/search")),
                ("TRUONGCODE_WEBSEARCH_EXA_URL", &exa.url("/mcp")),
            ],
        )
        .await;
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(
        output.status.code(),
        Some(2),
        "an unanswered webfetch ask must deny and exit 2\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let events = parse_events(&stdout);
    let (tool_output, is_error, _) = assert_tool_completed(&events, "websearch");
    assert!(is_error, "denied websearch is an error tool result");
    assert!(
        tool_output.contains("permission denied for webfetch on websearch: denied query"),
        "tool output:\n{tool_output}"
    );
    assert_eq!(
        tavily.request_count(),
        0,
        "a denied search must not reach Tavily"
    );
    assert_eq!(exa.request_count(), 0, "a denied search must not reach Exa");
    assert!(assistant_text(&events).contains("Search was not allowed."));

    provider.shutdown().await;
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_custom_agent_webfetch_deny_map_blocks_websearch() {
    let env = TuiEnv::new();
    env.write_project_agent(
        "guard",
        "---\ndescription: Guarded agent\nmode: primary\npermission:\n  webfetch: deny\n---\nGUARDED_AGENT_BODY\n",
    );
    let cassette = env._root.path().join("agent_deny_cassette.jsonl");
    let query = "guarded search";
    write_tool_cassette(&cassette, query, "Blocked by the agent map.", 1);
    let provider = MockCassetteServer::start(&cassette).await;
    env.write_models(provider.base_url());

    let tavily = SearchServer::start(tavily_ok()).await;
    let exa = SearchServer::start(exa_ok()).await;
    let output = env
        .run_cli(
            &[
                "run",
                "Search for something.",
                "--agent",
                "guard",
                "--yes",
                "--json",
            ],
            &[
                ("TRUONGCODE_WEBSEARCH_TAVILY_URL", &tavily.url("/search")),
                ("TRUONGCODE_WEBSEARCH_EXA_URL", &exa.url("/mcp")),
            ],
        )
        .await;
    let stdout = stdout_of(&output);
    let stderr = stderr_of(&output);
    assert_eq!(
        output.status.code(),
        Some(2),
        "custom-agent webfetch deny must win over --yes and exit 2\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("GUARDED_AGENT_BODY") || stdout.contains("Blocked by the agent map."),
        "the scripted turn ran: {stdout}"
    );
    let events = parse_events(&stdout);
    let (tool_output, is_error, _) = assert_tool_completed(&events, "websearch");
    assert!(is_error, "agent-denied websearch is an error result");
    assert!(
        tool_output.contains("permission denied for webfetch on websearch: guarded search"),
        "tool output:\n{tool_output}"
    );
    assert_eq!(
        tavily.request_count(),
        0,
        "the agent's webfetch deny map blocks the tool before the network"
    );
    assert_eq!(exa.request_count(), 0);
    assert!(assistant_text(&events).contains("Blocked by the agent map."));

    provider.shutdown().await;
    tavily.shutdown();
    exa.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_shot_cli_finishes_titles_and_uses_the_provider_only_when_configured() {
    let turn = include_str!("../../../tests/cassettes/anthropic/text_stream.jsonl");
    for (configured, expected, requests) in
        [(false, "Check web search", 1), (true, "Hello, world!", 2)]
    {
        let env = TuiEnv::new();
        let cassette = env._root.path().join("titles.jsonl");
        fs::write(&cassette, turn.repeat(2)).expect("title replay");
        let server = MockCassetteServer::start(&cassette).await;
        env.write_models(server.base_url());
        if configured {
            let path = env.workspace.join("opencode.toml");
            let project = fs::read_to_string(&path).expect("project");
            fs::write(path, format!("title_model = \"{TEST_MODEL}\"\n{project}"))
                .expect("explicit title model");
        }
        let output = env
            .run_cli(&["run", "Check \n web   search", "--json"], &[])
            .await;
        assert!(output.status.success(), "{}", stderr_of(&output));
        let list = env.run_cli(&["sessions", "--json"], &[]).await;
        let rows: Value = serde_json::from_str(&stdout_of(&list)).expect("sessions");
        assert_eq!(rows[0]["title"], expected);
        assert_eq!(server.request_count(), requests);
        server.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_search_opt_out_is_global_even_with_yes_and_project_provider() {
    let env = TuiEnv::new();
    let cassette = env._root.path().join("off_cassette.jsonl");
    write_tool_cassette(&cassette, "query", "Search disabled.", 1);
    let provider = MockCassetteServer::start(&cassette).await;
    env.write_models(provider.base_url());
    fs::create_dir_all(env.paths.global_config.parent().unwrap()).unwrap();
    fs::write(&env.paths.global_config, "[websearch]\nprovider=false\n").unwrap();
    let project = env.workspace.join("opencode.toml");
    let config = fs::read_to_string(&project).unwrap();
    fs::write(
        &project,
        format!("{config}\n[websearch]\nprovider='tavily'\n"),
    )
    .unwrap();
    let tavily = SearchServer::start(tavily_ok()).await;
    let exa = SearchServer::start(exa_ok()).await;
    let output = env
        .run_cli(
            &["run", "Search the web", "--yes", "--json"],
            &[
                ("TRUONGCODE_WEBSEARCH_TAVILY_URL", &tavily.url("/search")),
                ("TRUONGCODE_WEBSEARCH_EXA_URL", &exa.url("/mcp")),
            ],
        )
        .await;
    let events = parse_events(&stdout_of(&output));
    let (message, error, _) = assert_tool_completed(&events, "websearch");
    assert!(
        error && message.contains("web search is disabled"),
        "{message}"
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, AgentEvent::PermissionRequested { .. })));
    assert_eq!((tavily.request_count(), exa.request_count()), (0, 0));
    assert!(assistant_text(&events).contains("Search disabled."));
    provider.shutdown().await;
    tavily.shutdown();
    exa.shutdown();
}
