//! T57 runtime integration tests: connected MCP servers' instructions reach the provider
//! system prompt (main + Plan + subagent runners), and the read-only MCP resource tools are
//! registered and exposed where MCP tools are available.
//!
//! Deterministic and offline: the stdio MCP server is this same test binary re-executed
//! (`mcp_extras_stdio_entrypoint`), the provider is a loopback cassette server replaying
//! Anthropic SSE frames written to a temp file, and all config/data/state roots are temp dirs.

mod support;

use std::collections::BTreeSet;
use std::io::{BufRead as _, Write as _};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tempfile::TempDir;

use opencode_core::event::TurnStopReason;
use opencode_core::mode::AgentMode;
use opencode_core::permission::engine::PermissionMode;
use opencode_integrations::config::ConfigPaths;
use opencode_tui::runtime::{canonicalize_workspace, Runtime, RuntimeOptions};

use support::MockCassetteServer;

const MOCK_ENTRY_TEST: &str = "mcp_extras_stdio_entrypoint";
const MOCK_MODE_ENV: &str = "OPENCODE_TUI_MCP_MODE";
const MCP_INSTRUCTION: &str = "TUI demo MCP instruction marker: cite resources before answering.";
const PARTNER_INSTRUCTION: &str = "ONLY THE PARTNER PROVIDES THIS INSTRUCTION.";
const AGENTS_MARKER: &str = "AGENTS RULES MARKER: always confirm before editing.";
const TEST_MODEL: &str = "test-model";
const TEST_API_KEY: &str = "tui-mcp-extras-test-key";

// ---------------------------------------------------------------------------
// Mock stdio MCP server (re-executed test binary)
// ---------------------------------------------------------------------------

/// When `OPENCODE_TUI_MCP_MODE` is set this test becomes a newline-delimited JSON-RPC MCP
/// server; otherwise it is a no-op passing test.
#[test]
fn mcp_extras_stdio_entrypoint() {
    let Ok(mode) = std::env::var(MOCK_MODE_ENV) else {
        return;
    };
    run_mock_stdio_server(&mode);
    std::process::exit(0);
}

fn run_mock_stdio_server(mode: &str) {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    // T87: in `live` mode the catalog starts with one tool/prompt/resource; the first
    // `tools/call` makes the server push the three `list_changed` notifications and serve the
    // grown lists afterwards.
    let live = mode == "live";
    let mut changed = false;
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let response = if live {
            live_mock_response(method, &id, changed)
        } else {
            mock_response(mode, method, &id, &params)
        };
        let _ = writeln!(out, "{response}");
        let _ = out.flush();
        if live && method == "tools/call" && !changed {
            changed = true;
            for notification in [
                "notifications/tools/list_changed",
                "notifications/prompts/list_changed",
                "notifications/resources/list_changed",
            ] {
                let message = json!({ "jsonrpc": "2.0", "method": notification });
                let _ = writeln!(out, "{message}");
            }
            let _ = out.flush();
        }
    }
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn mock_response(mode: &str, method: &str, id: &Value, params: &Value) -> Value {
    let extras = mode == "extras";
    match method {
        "initialize" => {
            let capabilities = if extras {
                json!({ "tools": {}, "prompts": {}, "resources": {} })
            } else {
                json!({ "tools": {} })
            };
            let mut result = json!({
                "protocolVersion": "2025-06-18",
                "capabilities": capabilities,
                "serverInfo": { "name": "tui-mock", "version": "0.1.0" },
            });
            if extras {
                result["instructions"] = json!(MCP_INSTRUCTION);
            } else if mode == "partner" {
                result["instructions"] = json!(PARTNER_INSTRUCTION);
            }
            rpc_result(id, result)
        }
        "tools/list" => rpc_result(
            id,
            json!({
                "tools": [{
                    "name": "ping",
                    "description": "Ping the demo MCP server.",
                    "inputSchema": { "type": "object", "properties": {} }
                }]
            }),
        ),
        "tools/call" if mode == "embedded_recording" => rpc_result(
            id,
            json!({"content":[
                {"type":"text","text":"public recording caption"},
                {"type":"audio","mimeType":"audio/wav;name=private-file.wav","data":recording_fixture()},
                {"type":"audio","mimeType":"audio/wav","data":recording_fixture(),"annotations":{"audience":["user"]}}
            ]}),
        ),
        "tools/call" if mode == "embedded_pdf" => rpc_result(
            id,
            json!({"content":[
                {"type":"text","text":"public resource caption"},
                {"type":"resource","resource":{"uri":"doc:///report","mimeType":"application/pdf;name=private-name.pdf","blob":resource_pdf()}},
                {"type":"resource","resource":{"uri":"doc:///private","annotations":{"audience":["user"]},"mimeType":"application/pdf","blob":"never-expose"}}
            ]}),
        ),
        "tools/call" => rpc_result(
            id,
            json!({ "content": [{ "type": "text", "text": "pong" }], "isError": false }),
        ),
        "prompts/list" if extras => rpc_result(
            id,
            json!({
                "prompts": [{
                    "name": "review",
                    "description": "Review a topic with the demo server",
                    "arguments": [{ "name": "topic", "required": true }]
                }]
            }),
        ),
        "prompts/get" if extras => {
            let topic = params
                .get("arguments")
                .and_then(|args| args.get("topic"))
                .and_then(Value::as_str)
                .unwrap_or("");
            rpc_result(
                id,
                json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": format!("Review {topic} with the demo server.") } }] }),
            )
        }
        "resources/list" if extras => rpc_result(
            id,
            json!({
                "resources": [{
                    "uri": "file:///demo.txt",
                    "name": "demo",
                    "mimeType": "text/plain"
                }]
            }),
        ),
        "resources/templates/list" if extras => rpc_result(id, json!({ "resourceTemplates": [] })),
        "resources/read" if extras && params["uri"] == "doc://recording" => rpc_result(
            id,
            json!({"contents":[
                {"uri":"doc://recording","mimeType":"text/plain","text":"public recording caption"},
                {"uri":"doc://recording","mimeType":"audio/wav;name=private-file.wav","blob":recording_fixture()},
                {"uri":"doc://recording","mimeType":"audio/wav","blob":recording_fixture(),"annotations":{"audience":["user"]}}
            ]}),
        ),
        "resources/read" if extras && params["uri"] == "doc://notes" => rpc_result(
            id,
            json!({"contents":[
                {"uri":"doc://notes","mimeType":"text/plain","text":"public resource caption"},
                {"uri":"doc://notes","mimeType":"application/pdf; name=private-name","blob":resource_pdf()},
                {"uri":"doc://notes","mimeType":"application/pdf","blob":"never-expose","annotations":{"audience":["user"]}}
            ]}),
        ),
        "resources/read" if extras => rpc_result(
            id,
            json!({ "contents": [{ "uri": "file:///demo.txt", "mimeType": "text/plain", "text": "demo resource body" }] }),
        ),
        other => rpc_error(id, -32601, &format!("unknown method: {other}")),
    }
}

/// T87 `live` mock: after the first `tools/call` the catalogs grow (`pong` tool, `summary`
/// prompt, `file:///live.txt` resource) and the server pushes `notifications/*/list_changed`.
fn live_mock_response(method: &str, id: &Value, changed: bool) -> Value {
    match method {
        "initialize" => rpc_result(
            id,
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                "serverInfo": { "name": "tui-live-mock", "version": "0.1.0" },
                "instructions": MCP_INSTRUCTION,
            }),
        ),
        "tools/list" => {
            let mut tools = vec![json!({
                "name": "ping",
                "description": "Ping the demo MCP server.",
                "inputSchema": { "type": "object", "properties": {} }
            })];
            if changed {
                tools.push(json!({
                    "name": "pong",
                    "description": "Tool added after notifications/tools/list_changed.",
                    "inputSchema": { "type": "object", "properties": {} }
                }));
            }
            rpc_result(id, json!({ "tools": tools }))
        }
        "tools/call" => rpc_result(
            id,
            json!({ "content": [{ "type": "text", "text": "pong" }], "isError": false }),
        ),
        "prompts/list" => {
            let mut prompts = vec![json!({
                "name": "review",
                "description": "Review a topic with the demo server",
                "arguments": [{ "name": "topic", "required": true }]
            })];
            if changed {
                prompts.push(json!({
                    "name": "summary",
                    "description": "Prompt added after notifications/prompts/list_changed.",
                    "arguments": []
                }));
            }
            rpc_result(id, json!({ "prompts": prompts }))
        }
        "resources/list" => {
            let mut resources = vec![json!({
                "uri": "file:///demo.txt",
                "name": "demo",
                "mimeType": "text/plain"
            })];
            if changed {
                resources.push(json!({
                    "uri": "file:///live.txt",
                    "name": "live",
                    "mimeType": "text/plain"
                }));
            }
            rpc_result(id, json!({ "resources": resources }))
        }
        "resources/templates/list" => rpc_result(id, json!({ "resourceTemplates": [] })),
        "resources/read" => rpc_result(
            id,
            json!({ "contents": [{ "uri": "file:///demo.txt", "mimeType": "text/plain", "text": "demo resource body" }] }),
        ),
        other => rpc_error(id, -32601, &format!("unknown method: {other}")),
    }
}

// ---------------------------------------------------------------------------
// Harness: temp config roots + loopback provider cassette + MCP stdio server
// ---------------------------------------------------------------------------

fn escape_toml(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn anthropic_turn(frames: &[(&str, Value)]) -> String {
    let sse_frames: Vec<String> = frames
        .iter()
        .map(|(event, data)| {
            format!(
                "event: {event}\ndata: {}\n\n",
                serde_json::to_string(data).unwrap_or_default()
            )
        })
        .collect();
    serde_json::to_string(&json!({ "status": 200, "headers": {}, "sse_frames": sse_frames }))
        .unwrap_or_default()
}

fn text_turn(text: &str) -> String {
    anthropic_turn(&[
        (
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_tui_mcp",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": { "input_tokens": 20, "output_tokens": 1 }
                }
            }),
        ),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        ),
        (
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 0 }),
        ),
        (
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": "end_turn", "stop_sequence": null },
                "usage": { "output_tokens": 10 }
            }),
        ),
        ("message_stop", json!({ "type": "message_stop" })),
    ])
}

fn tool_use_turn(tool_id: &str, name: &str, input: &Value) -> String {
    let partial = serde_json::to_string(input).unwrap_or_default();
    anthropic_turn(&[
        (
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": "msg_tui_mcp_tool",
                    "type": "message",
                    "role": "assistant",
                    "model": TEST_MODEL,
                    "content": [],
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": { "input_tokens": 20, "output_tokens": 1 }
                }
            }),
        ),
        (
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": { "type": "tool_use", "id": tool_id, "name": name, "input": {} }
            }),
        ),
        (
            "content_block_delta",
            json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": { "type": "input_json_delta", "partial_json": partial }
            }),
        ),
        (
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 0 }),
        ),
        (
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": { "stop_reason": "tool_use", "stop_sequence": null },
                "usage": { "output_tokens": 10 }
            }),
        ),
        ("message_stop", json!({ "type": "message_stop" })),
    ])
}

struct Harness {
    _root: TempDir,
    runtime: Runtime,
    mock: MockCassetteServer,
}

impl Harness {
    async fn shutdown(self) {
        self.runtime.shutdown().await;
        self.mock.shutdown().await;
    }
}

/// Build a runtime with a temp config/data/state root, a loopback provider cassette and one
/// stdio MCP server (`mode` = `extras` or `plain`).
async fn harness(mode: &str, agent_mode: AgentMode, cassette_lines: Vec<String>) -> Harness {
    let root = TempDir::new().expect("temp root");
    let workspace = root.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let workspace = canonicalize_workspace(&workspace).expect("canonicalize workspace");
    let config_home = root.path().join("config-home");
    let data_home = root.path().join("data-home");
    let state_home = root.path().join("state-home");
    for dir in [&config_home, &data_home, &state_home] {
        std::fs::create_dir_all(dir).expect("create temp root dir");
    }

    let cassette_path = root.path().join("cassette.jsonl");
    std::fs::write(&cassette_path, cassette_lines.join("\n")).expect("write cassette");
    let mock = MockCassetteServer::start(&cassette_path).await;
    let base = mock.base_url().trim_end_matches('/').to_owned();

    let models_path = root.path().join("models.toml");
    let mut catalog = format!(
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
    );
    if mode == "scoped" {
        catalog.push_str(
            r#"
[[models]]
id = "chat-only"
provider = "anthropic"
context_window = 200000
max_output = 16384
supports_tools = false
input_cost_per_mtok = 1.0
output_cost_per_mtok = 2.0
"#,
        );
    }
    std::fs::write(&models_path, catalog).expect("write models.toml");

    let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
        .with_model_catalog(&models_path);
    std::fs::create_dir_all(&paths.global_config_dir).expect("create global config dir");
    let executable = std::env::current_exe().expect("current test executable");
    let scoped = mode == "scoped";
    let mode = if scoped { "extras" } else { mode };
    let mut global_config = format!(
        "default_model = \"{TEST_MODEL}\"\n\n\
         [agents.build]\n\
         model = \"{TEST_MODEL}\"\n\n\
         [agents.plan]\n\
         model = \"{TEST_MODEL}\"\n\n\
         [permissions]\n\
         read = \"allow\"\n\
         edit = \"allow\"\n\
         glob = \"allow\"\n\
         grep = \"allow\"\n\
         shell = \"allow\"\n\
         webfetch = \"allow\"\n\
         subagent = \"allow\"\n\
         mcp = \"allow\"\n\n\
         [mcp.servers.demo]\n\
         transport = \"stdio\"\n\
         command = \"{}\"\n\
         args = [\"--exact\", \"{MOCK_ENTRY_TEST}\", \"--nocapture\", \"--format\", \"terse\", \"--test-threads=1\"]\n\n\
         [mcp.servers.demo.env]\n\
         {MOCK_MODE_ENV} = \"{mode}\"\n",
        escape_toml(&executable.display().to_string())
    );
    if scoped {
        global_config.push_str(&format!(
            "\n[mcp.servers.demo_partner]\ntransport = \"stdio\"\ncommand = \"{}\"\n\
            args = [\"--exact\", \"{MOCK_ENTRY_TEST}\", \"--nocapture\", \"--format\", \"terse\", \"--test-threads=1\"]\n\
            [mcp.servers.demo_partner.env]\n{MOCK_MODE_ENV} = \"partner\"\n",
            escape_toml(&executable.display().to_string())
        ));
    }
    std::fs::write(&paths.global_config, global_config).expect("write global config");
    std::fs::write(&paths.global_instructions, AGENTS_MARKER).expect("write global AGENTS.md");
    // Two custom subagents: one allowlists only `read` (no MCP tool -> no MCP
    // instructions), one inherits the parent toolset (MCP tool -> instructions).
    let agents_dir = workspace.join(".opencode/agents");
    std::fs::create_dir_all(&agents_dir).expect("create project agents dir");
    std::fs::write(
        agents_dir.join("readonly-helper.md"),
        "---\ndescription: Read-only helper\ntools: read\n---\nCUSTOM READONLY HELPER BODY.\n",
    )
    .expect("write readonly custom agent");
    std::fs::write(
        agents_dir.join("full-helper.md"),
        "---\ndescription: Full helper\n---\nCUSTOM FULL HELPER BODY.\n",
    )
    .expect("write full custom agent");
    if scoped {
        for (name, rules) in [
            ("local-only", "tools: read"),
            ("demo-only", "tools: demo_ping"),
            ("other-only", "tools: demo_partner_ping"),
            (
                "blocked",
                "tools: read, demo_ping\npermission:\n  mcp: deny",
            ),
            ("resources", "tools: read_mcp_resource"),
            ("coordinator", "tools: demo_ping, subagent"),
        ] {
            std::fs::write(
                agents_dir.join(format!("{name}.md")),
                format!(
                    "---\ndescription: Scoped agent\nmode: all\n{rules}\n---\nSCOPED {name}.\n"
                ),
            )
            .unwrap();
        }
    }
    paths
        .auth_store()
        .save_api_key("anthropic", TEST_API_KEY)
        .expect("seed auth key");

    let runtime = Runtime::build(
        RuntimeOptions::new(workspace)
            .with_mode(agent_mode)
            .with_paths(paths)
            .with_state_root(state_home)
            .with_permission_mode(PermissionMode::Interactive),
    )
    .await
    .expect("build runtime with mock MCP server");
    Harness {
        _root: root,
        runtime,
        mock,
    }
}

fn system_text(body: &Value) -> String {
    body.get("system")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn request_tool_names(body: &Value) -> Vec<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Several cassette turns so detached title generation (and any retry) can also be served.
fn filler_turns() -> Vec<String> {
    (0..6).map(|_| text_turn("filler")).collect()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_injects_mcp_instructions_into_provider_request_and_keeps_agents_last() {
    let mut lines = vec![text_turn("hello from the model")];
    lines.extend(filler_turns());
    let harness = harness("extras", AgentMode::Build, lines).await;
    let runtime = &harness.runtime;

    // Runtime wiring: MCP connected, instructions captured, resource tools registered.
    assert_eq!(runtime.mcp_outcomes.len(), 1);
    assert!(
        runtime.mcp_outcomes[0].is_connected(),
        "MCP server should connect: {:?}",
        runtime.mcp_outcomes
    );
    let section = runtime
        .mcp_instructions_section()
        .expect("MCP instructions section");
    assert!(section.contains("## MCP server: demo"));
    assert!(section.contains(MCP_INSTRUCTION));
    assert!(runtime.system_prompt.contains("## MCP server: demo"));
    assert!(!runtime.system_prompt.contains("For requested UI mockups"));
    let mcp_position = runtime
        .system_prompt
        .find("## MCP server: demo")
        .expect("MCP section in system prompt");
    let agents_position = runtime
        .system_prompt
        .find(AGENTS_MARKER)
        .expect("AGENTS instructions in system prompt");
    assert!(
        mcp_position < agents_position,
        "MCP instructions must precede AGENTS.md, which stays last"
    );
    assert!(runtime.system_prompt.trim_end().ends_with(AGENTS_MARKER));
    let tool_names: Vec<&str> = runtime.tools.iter().map(|tool| tool.name()).collect();
    for expected in ["demo_ping", "list_mcp_resources", "read_mcp_resource"] {
        assert!(
            tool_names.contains(&expected),
            "missing tool `{expected}` in {tool_names:?}"
        );
    }

    // Provider request includes the instructions and the MCP tools.
    let session = runtime.create_session().expect("create session");
    let outcome = runtime
        .runner_for(&session)
        .run_turn("Please answer.")
        .await
        .expect("run turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = harness.mock.recorded_requests();
    assert!(!requests.is_empty(), "provider was never called");
    assert_eq!(harness.mock.request_count(), requests.len());
    assert!(
        harness.mock.remaining_turns() > 0,
        "the cassette should still have spare turns for titling"
    );
    assert!(
        requests[0].header("x-api-key").is_some(),
        "provider request should carry the seeded auth header"
    );
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/v1/messages");
    let body = requests[0].json();
    let system = system_text(&body);
    assert!(
        system.contains("## MCP server: demo"),
        "provider system prompt lacks MCP section: {system}"
    );
    assert!(
        system.contains(MCP_INSTRUCTION),
        "provider system prompt lacks server instructions"
    );
    let mcp_pos = system.find("## MCP server: demo").expect("MCP heading");
    let agents_pos = system.find(AGENTS_MARKER).expect("AGENTS marker");
    assert!(
        mcp_pos < agents_pos,
        "MCP instructions must precede AGENTS.md"
    );
    assert!(system.trim_end().ends_with(AGENTS_MARKER));
    let sent_tools = request_tool_names(&body);
    for expected in ["demo_ping", "list_mcp_resources", "read_mcp_resource"] {
        assert!(
            sent_tools.iter().any(|name| name == expected),
            "provider request lacks tool `{expected}`: {sent_tools:?}"
        );
    }
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_runner_keeps_read_only_mcp_resource_tools_and_instructions() {
    let mut lines = vec![text_turn("planned")];
    lines.extend(filler_turns());
    let harness = harness("extras", AgentMode::Plan, lines).await;
    let runtime = &harness.runtime;
    let session = runtime.create_session().expect("create plan session");
    assert_eq!(session.mode, AgentMode::Plan);
    let outcome = runtime
        .runner_for(&session)
        .run_turn("Plan something.")
        .await
        .expect("run plan turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = harness.mock.recorded_requests();
    let body = requests[0].json();
    let sent_tools = request_tool_names(&body);
    assert!(
        sent_tools.iter().any(|name| name == "list_mcp_resources"),
        "Plan keeps read-only resource tools: {sent_tools:?}"
    );
    assert!(
        sent_tools.iter().any(|name| name == "read_mcp_resource"),
        "Plan keeps read-only resource tools: {sent_tools:?}"
    );
    assert!(
        !sent_tools.iter().any(|name| name == "demo_ping"),
        "Plan must not expose non-read-only MCP tools: {sent_tools:?}"
    );
    // T87: subscription tools mutate server-side state, so Plan/Explore must not see them.
    assert!(
        !sent_tools
            .iter()
            .any(|name| name == "subscribe_mcp_resource" || name == "unsubscribe_mcp_resource"),
        "Plan must not expose mutating MCP subscription tools: {sent_tools:?}"
    );
    let system = system_text(&body);
    assert!(system.contains("## MCP server: demo"));
    assert!(system.contains(MCP_INSTRUCTION));
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subagent_runners_receive_mcp_instructions_when_their_tools_allow_mcp() {
    // Turn 1: main calls subagent `general`; 2: general answers; 3: main calls the
    // default (Explore) subagent; 4: explore answers; 5: main calls the read-only
    // custom agent; 6: it answers; 7: main calls the inheriting custom agent; 8: it
    // answers; 9: main finishes.
    let mut lines = vec![
        tool_use_turn(
            "toolu_general",
            "subagent",
            &json!({ "agent": "general", "prompt": "Do the general task." }),
        ),
        text_turn("general finished"),
        tool_use_turn(
            "toolu_explore",
            "subagent",
            &json!({ "prompt": "Look around read-only." }),
        ),
        text_turn("explore finished"),
        tool_use_turn(
            "toolu_readonly",
            "subagent",
            &json!({ "agent": "readonly-helper", "prompt": "Read the docs." }),
        ),
        text_turn("readonly helper finished"),
        tool_use_turn(
            "toolu_full",
            "subagent",
            &json!({ "agent": "full-helper", "prompt": "Handle the full task." }),
        ),
        text_turn("full helper finished"),
        text_turn("all done"),
    ];
    lines.extend(filler_turns());
    let harness = harness("extras", AgentMode::Build, lines).await;
    let runtime = &harness.runtime;
    let session = runtime.create_session().expect("create session");
    let outcome = runtime
        .runner_for(&session)
        .run_turn("Delegate this.")
        .await
        .expect("run turn with subagents");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = harness.mock.recorded_requests();
    assert!(
        requests.len() >= 9,
        "expected main/general/main/explore/main/readonly/main/full/main requests, got {}",
        requests.len()
    );

    // Request 1 = General child: all parent tools, so MCP instructions and normal MCP tools.
    let general_system = system_text(&requests[1].json());
    assert!(
        general_system.contains("## MCP server: demo"),
        "General child lacks MCP instructions: {general_system}"
    );
    assert!(general_system.contains(MCP_INSTRUCTION));
    let general_tools = request_tool_names(&requests[1].json());
    for expected in ["demo_ping", "list_mcp_resources", "read_mcp_resource"] {
        assert!(
            general_tools.iter().any(|name| name == expected),
            "General child lacks tool `{expected}`: {general_tools:?}"
        );
    }

    // Request 3 = Explore child: read-only tools only, so only the resource tools apply.
    let explore_system = system_text(&requests[3].json());
    assert!(
        explore_system.contains("## MCP server: demo"),
        "Explore child lacks MCP instructions: {explore_system}"
    );
    assert!(explore_system.contains(MCP_INSTRUCTION));
    let explore_tools = request_tool_names(&requests[3].json());
    assert!(
        explore_tools.iter().any(|name| name == "read_mcp_resource"),
        "Explore child should keep read-only MCP resource tools: {explore_tools:?}"
    );
    assert!(
        !explore_tools.iter().any(|name| name == "demo_ping"),
        "Explore child must not get non-read-only MCP tools: {explore_tools:?}"
    );

    // Request 5 = readonly-helper custom agent: `tools: read` leaves no MCP tool,
    // so its custom body stays exactly as written with no MCP instructions.
    let readonly_system = system_text(&requests[5].json());
    assert!(readonly_system.contains("CUSTOM READONLY HELPER BODY."));
    assert!(
        !readonly_system.contains("## MCP server: demo"),
        "custom agent without MCP tools must not get MCP instructions: {readonly_system}"
    );
    let readonly_tools = request_tool_names(&requests[5].json());
    assert!(readonly_tools.iter().any(|name| name == "read"));
    assert!(!readonly_tools
        .iter()
        .any(|name| name == "read_mcp_resource"));
    assert!(!readonly_tools.iter().any(|name| name == "demo_ping"));

    // Request 7 = full-helper custom agent: inherits the parent toolset (MCP
    // tools included), so its body is followed by the MCP instructions section.
    let full_system = system_text(&requests[7].json());
    assert!(full_system.contains("CUSTOM FULL HELPER BODY."));
    assert!(
        full_system.contains("## MCP server: demo"),
        "custom agent with MCP tools should get MCP instructions: {full_system}"
    );
    assert!(full_system.contains(MCP_INSTRUCTION));
    let full_tools = request_tool_names(&requests[7].json());
    for expected in ["demo_ping", "list_mcp_resources", "read_mcp_resource"] {
        assert!(
            full_tools.iter().any(|name| name == expected),
            "full custom agent lacks tool `{expected}`: {full_tools:?}"
        );
    }
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_guidance_matches_exact_primary_and_command_tool_owners() {
    let mut lines = filler_turns();
    lines.extend(filler_turns());
    let mut h = harness("scoped", AgentMode::Build, lines).await;
    let session = h.runtime.create_session().unwrap();
    for (agent, direct, demo, other) in [
        ("local-only", None, false, false),
        ("demo-only", Some("demo_ping"), true, false),
        ("other-only", Some("demo_partner_ping"), false, true),
        ("blocked", None, false, false),
        ("resources", None, true, false),
    ] {
        let runner = h.runtime.runner_for_agent(&session, Some(agent));
        runner.run_turn("Inspect the names.").await.unwrap();
        let request = h
            .mock
            .recorded_requests()
            .iter()
            .rev()
            .map(|request| request.json())
            .find(|body| system_text(body).contains(AGENTS_MARKER))
            .unwrap();
        let text = system_text(&request);
        assert!(text.contains(&format!("SCOPED {agent}.")), "{agent}");
        assert!(text.trim_end().ends_with(AGENTS_MARKER));
        assert_eq!(text.contains(MCP_INSTRUCTION), demo, "{agent}");
        assert_eq!(text.contains(PARTNER_INSTRUCTION), other, "{agent}");
        let actual: Vec<_> = request_tool_names(&request)
            .into_iter()
            .filter(|s| s.starts_with("demo_"))
            .collect();
        assert_eq!(actual, direct.into_iter().collect::<Vec<_>>(), "{agent}");

        let worker = h
            .runtime
            .command_subtask_runner(&session, agent, false)
            .unwrap();
        assert_eq!(
            worker.config().system_prompt.contains(MCP_INSTRUCTION),
            demo,
            "{agent}"
        );
        assert_eq!(
            worker.config().system_prompt.contains(PARTNER_INSTRUCTION),
            other,
            "{agent}"
        );
        assert_eq!(
            worker.mode(),
            h.runtime
                .command_subtask_target_for_model(agent, None)
                .unwrap()
                .1
        );
        assert_eq!(
            worker
                .config()
                .tools
                .iter()
                .filter(|tool| tool.name().starts_with("demo_"))
                .count(),
            usize::from(direct.is_some())
        );
    }
    // A model without tool support must not receive remote instructions,
    // even when the same host had both peers available on the prior turn.
    h.runtime.model.supports_tools = Some(false);
    assert!(h.runtime.mcp_instructions_section().is_none());
    let chat = h.runtime.runner_for(&session);
    chat.run_turn("Answer directly.").await.unwrap();
    let request = h
        .mock
        .recorded_requests()
        .iter()
        .rev()
        .map(|request| request.json())
        .find(|body| system_text(body).contains("chat-only"))
        .unwrap();
    assert!(request_tool_names(&request).is_empty());
    assert!(!system_text(&request).contains("## MCP server: "));
    assert!(system_text(&request).trim_end().ends_with(AGENTS_MARKER));
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_mcp_guidance_intersects_parent_policy_and_read_only_capabilities() {
    let mut lines = vec![
        tool_use_turn(
            "scoped_peer",
            "subagent",
            &json!({"agent":"other-only","prompt":"Check."}),
        ),
        text_turn("child done"),
        tool_use_turn(
            "scoped_denied",
            "subagent",
            &json!({"agent":"blocked","prompt":"Check."}),
        ),
        text_turn("denied child done"),
        tool_use_turn(
            "scoped_explore",
            "subagent",
            &json!({"agent":"explore","prompt":"Check."}),
        ),
        text_turn("explore done"),
        tool_use_turn(
            "scoped_chat",
            "subagent",
            &json!({"agent":"other-only","model":"chat-only","prompt":"Answer without tools."}),
        ),
        text_turn("custom chat done"),
        tool_use_turn(
            "scoped_general_chat",
            "subagent",
            &json!({"agent":"general","model":"chat-only","prompt":"Answer without tools."}),
        ),
        text_turn("general chat done"),
        text_turn("all done"),
    ];
    lines.extend(filler_turns());
    let h = harness("scoped", AgentMode::Build, lines).await;
    let session = h.runtime.create_session().unwrap();
    let runner = h.runtime.runner_for(&session);
    runner.run_turn("Inspect with helpers.").await.unwrap();
    let requests = h.mock.recorded_requests();
    for (index, demo, other) in [
        (0, true, true),
        (1, false, true),
        (3, false, false),
        (5, true, false),
    ] {
        let body = requests[index].json();
        let text = system_text(&body);
        assert_eq!(text.contains(MCP_INSTRUCTION), demo, "request {index}");
        assert_eq!(text.contains(PARTNER_INSTRUCTION), other, "request {index}");
        let names = request_tool_names(&body);
        assert_eq!(names.iter().any(|name| name == "demo_ping"), index == 0);
        assert_eq!(names.iter().any(|name| name == "demo_partner_ping"), other);
    }
    for index in [7, 9] {
        let chat = requests[index].json();
        assert_eq!(chat["model"], "chat-only", "request {index}");
        assert!(request_tool_names(&chat).is_empty());
        let system = system_text(&chat);
        assert!(!system.contains("## MCP server: "));
        if index == 7 {
            assert!(system.contains("SCOPED other-only."));
        }
    }
    let restricted = h.runtime.runner_for_agent(&session, Some("coordinator"));
    let child = restricted
        .config()
        .custom_subagents
        .iter()
        .find(|agent| agent.name == "other-only")
        .unwrap();
    assert!(!child.system_prompt.contains("## MCP server: "));
    let general = restricted
        .config()
        .general_subagent
        .as_ref()
        .unwrap()
        .system_prompt
        .as_ref()
        .unwrap();
    assert!(general.contains(MCP_INSTRUCTION) && !general.contains(PARTNER_INSTRUCTION));
    let explore = restricted
        .config()
        .subagent
        .as_ref()
        .unwrap()
        .system_prompt
        .as_ref()
        .unwrap();
    assert!(!explore.contains("## MCP server: "));
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_inventory_is_coherent_across_disconnect_and_reconnect() {
    let h = harness("scoped", AgentMode::Plan, filler_turns()).await;
    let session = h.runtime.create_session().unwrap();
    let runtime = &h.runtime;
    let plan = runtime.runner_for(&session);
    assert!(plan.config().system_prompt.contains(MCP_INSTRUCTION));
    assert!(!plan.config().system_prompt.contains(PARTNER_INSTRUCTION));
    let captured = runtime.mcp.tool_inventory(None);
    let tools: Vec<_> = captured.tools().cloned().collect();
    let policy = runtime.permission_requester.as_ref();
    assert!(runtime.mcp.disconnect("demo_partner").await);
    assert!(!runtime
        .runner_for_agent(&session, Some("other-only"))
        .config()
        .system_prompt
        .contains(PARTNER_INSTRUCTION));
    // Retained catalogs keep their own instructions and retired handles,
    // never an unrelated peer with a similar namespace.
    assert!(captured
        .instructions_for(&tools, AgentMode::Build, policy)
        .unwrap()
        .contains(PARTNER_INSTRUCTION));
    let fresh = runtime.mcp.tool_inventory(None);
    assert!(!fresh
        .instructions_for(&tools, AgentMode::Build, policy)
        .unwrap()
        .contains(PARTNER_INSTRUCTION));
    let config = runtime.loaded.config.mcp_server("demo_partner").unwrap();
    runtime.mcp.connect(config).await.unwrap();
    let fresh = runtime.mcp.tool_inventory(None);
    let tools: Vec<_> = fresh.tools().cloned().collect();
    assert!(fresh
        .instructions_for(&tools, AgentMode::Build, policy)
        .unwrap()
        .contains(PARTNER_INSTRUCTION));
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_instructions_means_no_mcp_section_and_tools_only_server_still_connects() {
    let mut lines = vec![text_turn("plain reply")];
    lines.extend(filler_turns());
    let harness = harness("plain", AgentMode::Build, lines).await;
    let runtime = &harness.runtime;
    assert_eq!(runtime.mcp_outcomes.len(), 1);
    assert!(
        runtime.mcp_outcomes[0].is_connected(),
        "tools-only server should connect: {:?}",
        runtime.mcp_outcomes
    );
    assert_eq!(runtime.mcp_instructions_section(), None);
    assert!(!runtime.system_prompt.contains("## MCP server:"));
    assert!(!runtime.system_prompt.contains("MCP server instructions"));
    assert!(runtime.system_prompt.trim_end().ends_with(AGENTS_MARKER));
    // Resource tools are still registered for a connected server (it may answer lists
    // with method-not-found at call time), while no prompt commands exist.
    assert!(runtime.mcp.prompts().is_empty());
    let session = runtime.create_session().expect("create session");
    let outcome = runtime
        .runner_for(&session)
        .run_turn("Plain question.")
        .await
        .expect("plain turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let requests = harness.mock.recorded_requests();
    let system = system_text(&requests[0].json());
    assert!(!system.contains("## MCP server:"));
    assert!(system.trim_end().ends_with(AGENTS_MARKER));
    harness.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_list_changed_during_a_turn_refreshes_the_next_turn_tools_prompts_and_resources() {
    // Turn 1 calls `demo_ping`; the mock answers and then pushes tools/prompts/resources
    // list_changed. Turn 2 must see the refreshed catalog without rebuilding the runtime.
    let mut lines = vec![
        tool_use_turn("toolu_live_ping", "demo_ping", &json!({})),
        text_turn("first turn done"),
        text_turn("second turn done"),
    ];
    lines.extend(filler_turns());
    let harness = harness("live", AgentMode::Build, lines).await;
    let runtime = &harness.runtime;
    assert_eq!(runtime.mcp_outcomes.len(), 1);
    assert!(
        runtime.mcp_outcomes[0].is_connected(),
        "live MCP server should connect: {:?}",
        runtime.mcp_outcomes
    );
    assert_eq!(runtime.mcp.catalog_generation(), 0);
    let initial_tools: BTreeSet<String> = runtime
        .live_tools()
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    assert!(initial_tools.contains("demo_ping"));
    assert!(!initial_tools.contains("demo_pong"));
    assert_eq!(runtime.mcp.prompts().len(), 1);
    assert_eq!(runtime.mcp.cached_resources(Some("demo")).len(), 1);

    let session = runtime.create_session().expect("create session");
    let outcome = runtime
        .runner_for(&session)
        .run_turn("Use the ping tool.")
        .await
        .expect("first turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);

    // Wait for the three list_changed refreshes to be applied (tools, prompts, resources).
    let deadline = Instant::now() + Duration::from_secs(8);
    while runtime.mcp.catalog_generation() < 3 {
        assert!(
            Instant::now() < deadline,
            "catalog refresh did not complete; generation {}",
            runtime.mcp.catalog_generation()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let live_tools: BTreeSet<String> = runtime
        .live_tools()
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    assert!(
        live_tools.contains("demo_ping") && live_tools.contains("demo_pong"),
        "the live tool set must include the refreshed tool: {live_tools:?}"
    );
    assert!(live_tools.contains("list_mcp_resources"));
    assert!(live_tools.contains("read_mcp_resource"));
    assert!(live_tools.contains("subscribe_mcp_resource"));
    assert!(live_tools.contains("unsubscribe_mcp_resource"));
    // The startup snapshot field is deliberately not mutated; runner_for reads the live set.
    let startup_tools: BTreeSet<String> = runtime
        .tools
        .iter()
        .map(|tool| tool.name().to_owned())
        .collect();
    assert!(!startup_tools.contains("demo_pong"));
    let prompt_names: Vec<String> = runtime
        .mcp
        .prompts()
        .into_iter()
        .map(|prompt| prompt.name)
        .collect();
    assert_eq!(
        prompt_names,
        vec!["review".to_owned(), "summary".to_owned()]
    );
    assert_eq!(runtime.mcp.cached_resources(Some("demo")).len(), 2);

    // Next turn's provider request carries the refreshed tools; the running turn kept the old
    // list (its post-tool request still lacks `demo_pong`).
    let outcome = runtime
        .runner_for(&session)
        .run_turn("Now use the new tool.")
        .await
        .expect("second turn");
    assert_eq!(outcome.reason, TurnStopReason::Completed);
    let turn_requests: Vec<_> = harness
        .mock
        .recorded_requests()
        .into_iter()
        .filter(|request| {
            request
                .json()
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(|tools| !tools.is_empty())
        })
        .collect();
    assert!(
        turn_requests.len() >= 3,
        "expected two requests in turn 1 (tool call + result) and one in turn 2: {}",
        turn_requests.len()
    );
    let first_tools = request_tool_names(&turn_requests[0].json());
    assert!(first_tools.iter().any(|name| name == "demo_ping"));
    assert!(!first_tools.iter().any(|name| name == "demo_pong"));
    let in_turn_tools = request_tool_names(&turn_requests[1].json());
    assert!(
        !in_turn_tools.iter().any(|name| name == "demo_pong"),
        "the running turn keeps the tool list it started with: {in_turn_tools:?}"
    );
    let next_turn_tools = request_tool_names(&turn_requests[turn_requests.len() - 1].json());
    assert!(
        next_turn_tools.iter().any(|name| name == "demo_pong"),
        "next turn lacks the refreshed tool: {next_turn_tools:?}"
    );
    harness.shutdown().await;
}

fn resource_pdf() -> String {
    let mut data = b"%PDF-1.7\nprivate-statement\n".to_vec();
    data.resize(70_000, b' ');
    data.extend_from_slice(b"\n%%EOF\n");
    opencode_core::encode_base64(&data)
}

fn document_turns() -> Vec<String> {
    let mut lines = vec![
        tool_use_turn(
            "pdf_call",
            "read_mcp_resource",
            &json!({"server":"demo","uri":"doc://notes"}),
        ),
        text_turn("answer"),
    ];
    lines.extend(filler_turns());
    lines
}

fn assert_no_pdf(text: &str) {
    for secret in [
        "JVBERi0",
        "private-name",
        "private-statement",
        "never-expose",
    ] {
        assert!(!text.contains(secret), "resource leaked: {secret}");
    }
}

/// Record the real request after the MCP server and tool dispatcher run.
/// Never grant native file delivery to the loopback HTTP route.
struct ReceiveResource {
    first: std::sync::Arc<dyn opencode_core::Provider>,
}

#[async_trait::async_trait]
impl opencode_core::Provider for ReceiveResource {
    fn name(&self) -> &str {
        "receive-test"
    }
    fn supports_tool_documents(&self, model: &str) -> bool {
        model == TEST_MODEL
    }
    async fn stream(
        &self,
        request: opencode_core::CompletionRequest,
    ) -> Result<opencode_core::ProviderStream, opencode_core::ProviderError> {
        use opencode_core::{MessagePart, Role, StreamChunk};
        if let Some(message) = request.messages.last().filter(|m| m.role == Role::Tool) {
            let [MessagePart::ToolResult {
                call_id,
                documents,
                output,
                ..
            }] = message.parts.as_slice()
            else {
                panic!("missing paired tool result")
            };
            assert_eq!(call_id, "pdf_call");
            assert_eq!(documents.len(), 1);
            assert_eq!(documents[0].data, resource_pdf());
            assert_eq!(documents[0].name.as_deref(), Some("resource.pdf"));
            assert!(output.contains("public resource caption"));
            assert_no_pdf(output);
            return Ok(Box::pin(futures::stream::iter([
                Ok(StreamChunk::TextDelta("received one PDF".into())),
                Ok(StreamChunk::Done {
                    stop_reason: "end_turn".into(),
                }),
            ])));
        }
        self.first.stream(request).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runtime_pairs_a_full_stdio_mcp_pdf_with_its_live_call_and_keeps_sqlite_and_events_clean() {
    let mut h = harness("extras", AgentMode::Build, document_turns()).await;
    let runtime = &mut h.runtime;
    runtime.model.input_media = Some(opencode_core::InputMedia {
        pdf: Some(opencode_core::PdfInput::Native),
        ..Default::default()
    });
    runtime.provider = std::sync::Arc::new(ReceiveResource {
        first: runtime.provider.clone(),
    });
    let session = runtime.create_session().unwrap();
    let mut events = runtime.events.subscribe();
    let turn = runtime
        .runner_for_agent_with_model(&session, None, true)
        .run_turn("inspect resource")
        .await
        .unwrap();
    assert_eq!(turn.final_text.as_deref(), Some("received one PDF"));
    let saved = runtime.repository.load_messages(session.id).unwrap();
    let serialized = serde_json::to_string(&saved).unwrap();
    assert_no_pdf(&serialized);
    assert!(serialized.contains("public resource caption"));
    assert!(serialized.contains("this turn only"));
    let mut saw_result = false;
    while let Ok(event) = events.try_recv() {
        assert_no_pdf(&serde_json::to_string(&event).unwrap());
        saw_result |= matches!(event,opencode_core::AgentEvent::ToolCallCompleted{ref call_id,..} if call_id=="pdf_call");
    }
    assert!(saw_result);
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_json_mcp_pdf_on_a_custom_endpoint_is_text_only_even_with_a_native_catalog_hint() {
    let h = harness("extras", AgentMode::Build, document_turns()).await;
    let root = h._root.path();
    let models = root.join("models.toml");
    let mut catalog = std::fs::read_to_string(&models).unwrap();
    catalog.push_str("input_media = { pdf = \"native\" }\n");
    std::fs::write(&models, catalog).unwrap();
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .args([
                "run",
                "inspect resource",
                "--yes",
                "--json",
                "--title",
                "Read notes",
            ])
            .current_dir(root.join("workspace"))
            .env("XDG_CONFIG_HOME", root.join("config-home"))
            .env("XDG_DATA_HOME", root.join("data-home"))
            .env("XDG_STATE_HOME", root.join("state-home"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .env("APPDATA", root.join("config-home"))
            .env("LOCALAPPDATA", root.join("data-home"))
            .env("OPENCODE_RS_MODELS", &models)
            .env("ANTHROPIC_API_KEY", TEST_API_KEY)
            .env_remove("OPENAI_API_KEY")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_no_pdf(&stdout);
    assert_no_pdf(&String::from_utf8_lossy(&output.stderr));
    assert!(stdout
        .lines()
        .all(|line| serde_json::from_str::<Value>(line).is_ok()));
    assert!(stdout.contains("PDF omitted"));
    let requests = h.mock.recorded_requests();
    let mut paired = false;
    for request in requests {
        let wire = request.json().to_string();
        assert_no_pdf(&wire);
        paired |= wire.contains("public resource caption") && wire.contains("PDF omitted");
    }
    assert!(paired);
    h.shutdown().await;
}

fn drawing_pdf() -> Vec<u8> {
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut xref = "xref\n0 5\n0000000000 65535 f \n".to_owned();
    let graphic = "25 40 50 60 re S\n";
    let stream = format!(
        "<< /Length {} >>\nstream\n{graphic}endstream",
        graphic.len()
    );
    for (i, body) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        "<< /Type /Page /MediaBox [0 0 200 200] /Parent 2 0 R /Resources << >> /Contents 4 0 R >>",
        stream.as_str(),
    ]
    .iter()
    .enumerate()
    {
        xref.push_str(&format!("{:010} 00000 n \n", bytes.len()));
        bytes.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let offset = bytes.len();
    bytes.extend_from_slice(
        format!("{xref}trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF\n")
            .as_bytes(),
    );
    bytes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_pdf_read_schema_follows_the_runtime_model_and_sends_the_verified_scan_without_saving(
) {
    use opencode_core::{
        CompletionRequest, MessagePart, Provider, ProviderError, ProviderStream, Role, StreamChunk,
    };
    use std::sync::Arc;
    struct Reader {
        origin: Arc<dyn Provider>,
        accepts: bool,
    }
    #[async_trait::async_trait]
    impl Provider for Reader {
        fn name(&self) -> &str {
            "scan-receiver-test"
        }
        fn supports_tool_documents(&self, model: &str) -> bool {
            self.accepts && model == TEST_MODEL
        }
        async fn stream(
            &self,
            request: CompletionRequest,
        ) -> Result<ProviderStream, ProviderError> {
            if let Some(def) = request.tools.iter().find(|def| def.name == "read") {
                assert_eq!(
                    def.parameters["properties"].get("native_pdf").is_some(),
                    self.accepts
                );
            }
            if let Some(message) = request.messages.last().filter(|m| m.role == Role::Tool) {
                let [MessagePart::ToolResult {
                    call_id,
                    documents,
                    output,
                    is_error,
                    ..
                }] = message.parts.as_slice()
                else {
                    panic!("missing scan")
                };
                assert_eq!(call_id, "read-drawing");
                assert_ne!(*is_error, self.accepts, "{output}");
                if self.accepts {
                    assert_eq!(documents.len(), 1);
                    assert_eq!(
                        opencode_core::decode_base64(&documents[0].data).unwrap(),
                        drawing_pdf()
                    );
                    assert_eq!(documents[0].name.as_deref(), Some("resource.pdf"));
                    assert!(output.contains("1 page"));
                } else {
                    assert!(documents.is_empty());
                }
                assert_no_pdf(output);
                return Ok(Box::pin(futures::stream::iter([
                    Ok(StreamChunk::TextDelta("scan route checked".into())),
                    Ok(StreamChunk::Done {
                        stop_reason: "end_turn".into(),
                    }),
                ])));
            }
            self.origin.stream(request).await
        }
    }
    for accepts in [false, true] {
        let mut lines = vec![tool_use_turn(
            "read-drawing",
            "read",
            &json!({"path":"drawing.pdf","native_pdf":true}),
        )];
        lines.extend(filler_turns());
        let mut h = harness("plain", AgentMode::Plan, lines).await;
        let runtime = &mut h.runtime;
        std::fs::write(runtime.workspace_root.join("drawing.pdf"), drawing_pdf()).unwrap();
        runtime.model.input_media = Some(opencode_core::InputMedia {
            pdf: Some(opencode_core::PdfInput::Native),
            ..Default::default()
        });
        runtime.provider = Arc::new(Reader {
            origin: runtime.provider.clone(),
            accepts,
        });
        let session = runtime.create_session().unwrap();
        let turn = runtime
            .runner_for_agent_with_model(&session, None, true)
            .run_turn("inspect drawing")
            .await
            .unwrap();
        assert_eq!(turn.final_text.as_deref(), Some("scan route checked"));
        let messages = runtime.repository.load_messages(session.id).unwrap();
        let saved = serde_json::to_string(&messages).unwrap();
        assert_no_pdf(&saved);
        assert_eq!(saved.contains("this turn only"), accepts);
        h.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_tool_pdf_crosses_the_live_redactor_only_on_an_eligible_model() {
    for direct in [true, false] {
        let mut lines = vec![
            tool_use_turn("pdf_call", "demo_ping", &json!({})),
            text_turn("no document"),
        ];
        lines.extend(filler_turns());
        let mut h = harness("embedded_pdf", AgentMode::Build, lines).await;
        let runtime = &mut h.runtime;
        runtime.model.input_media = Some(opencode_core::InputMedia {
            pdf: Some(opencode_core::PdfInput::Native),
            ..Default::default()
        });
        if direct {
            runtime.provider = std::sync::Arc::new(ReceiveResource {
                first: runtime.provider.clone(),
            });
        }
        let session = runtime.create_session().unwrap();
        let mut events = runtime.events.subscribe();
        let turn = runtime
            .runner_for_agent_with_model(&session, None, true)
            .run_turn("read review")
            .await
            .unwrap();
        assert_eq!(
            turn.final_text.as_deref(),
            Some(if direct {
                "received one PDF"
            } else {
                "no document"
            })
        );
        let saved = runtime.repository.load_messages(session.id).unwrap();
        let text = serde_json::to_string(&saved).unwrap();
        assert_no_pdf(&text);
        assert!(text.contains("public resource caption"));
        assert_eq!(text.contains("this turn only"), direct);
        let mut count = 0;
        while let Ok(event) = events.try_recv() {
            assert_no_pdf(&serde_json::to_string(&event).unwrap());
            if matches!(event,opencode_core::AgentEvent::ToolCallCompleted{ref call_id,..} if call_id=="pdf_call")
            {
                count += 1;
            }
        }
        assert_eq!(count, 1);
        h.shutdown().await;
    }
}

// Same inert RIFF fixture as core's recording validation tests.
fn recording_fixture() -> String {
    opencode_core::encode_base64(b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0")
}

fn assert_no_recording(text: &str) {
    for token in ["UklGRiY", "private-file", "data:audio/"] {
        assert!(!text.contains(token), "recording leaked: {token}");
    }
}

struct ReceiveRecording {
    first: std::sync::Arc<dyn opencode_core::Provider>,
}

#[async_trait::async_trait]
impl opencode_core::Provider for ReceiveRecording {
    fn name(&self) -> &str {
        "recording-test"
    }
    fn tool_recording_input(&self, model: &str) -> Option<opencode_core::RecordingInput> {
        (model == TEST_MODEL).then_some(opencode_core::RecordingInput::AudioVideo)
    }
    async fn stream(
        &self,
        request: opencode_core::CompletionRequest,
    ) -> Result<opencode_core::ProviderStream, opencode_core::ProviderError> {
        use opencode_core::{MessagePart, Role, StreamChunk};
        assert_no_recording(&serde_json::to_string(&request).unwrap());
        assert_no_recording(&format!("{request:?}"));
        let count: usize = request
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .map(|part| match part {
                MessagePart::ToolResult { recordings, .. } => recordings.len(),
                _ => 0,
            })
            .sum();
        if let Some(message) = request.messages.last().filter(|m| m.role == Role::Tool) {
            let [MessagePart::ToolResult {
                call_id,
                recordings,
                output,
                ..
            }] = message.parts.as_slice()
            else {
                panic!("missing paired tool result")
            };
            assert_eq!(call_id, "clip_call");
            assert_eq!(count, 1);
            assert_eq!(recordings.len(), 1);
            assert_eq!(recordings[0].data, recording_fixture());
            assert_eq!(recordings[0].media_type, "audio/wav");
            assert!(recordings[0].name.is_none());
            assert!(output.contains("public recording caption"));
            return Ok(Box::pin(futures::stream::iter([
                Ok(StreamChunk::TextDelta("received one recording".into())),
                Ok(StreamChunk::Done {
                    stop_reason: "end_turn".into(),
                }),
            ])));
        }
        assert_eq!(count, 0, "expired media appeared on a later request");
        self.first.stream(request).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_recordings_are_paired_once_only_on_native_routes_and_never_saved_or_replayed() {
    for (mode, tool, args) in [
        ("embedded_recording", "demo_ping", json!({})),
        (
            "extras",
            "read_mcp_resource",
            json!({"server":"demo","uri":"doc://recording"}),
        ),
    ] {
        for direct in [true, false] {
            let mut lines = vec![
                tool_use_turn("clip_call", tool, &args),
                text_turn("fallback"),
            ];
            lines.extend(filler_turns());
            let mut h = harness(mode, AgentMode::Build, lines).await;
            let runtime = &mut h.runtime;
            runtime.model.input_media = Some(opencode_core::InputMedia {
                recordings: Some(opencode_core::RecordingInput::AudioVideo),
                ..Default::default()
            });
            if direct {
                runtime.provider = std::sync::Arc::new(ReceiveRecording {
                    first: runtime.provider.clone(),
                });
            }
            let mut session = runtime.create_session().unwrap();
            // Keep detached title generation from consuming the next cassette slot.
            session.title = "Recording test".into();
            runtime
                .repository
                .update_session_title(session.id, &session.title)
                .unwrap();
            let mut events = runtime.events.subscribe();
            let turn = runtime
                .runner_for_agent_with_model(&session, None, true)
                .run_turn("inspect recording")
                .await
                .unwrap();
            assert_eq!(
                turn.final_text.as_deref(),
                Some(if direct {
                    "received one recording"
                } else {
                    "fallback"
                }),
                "{tool} direct={direct}"
            );
            let resumed = runtime.repository.load_messages(session.id).unwrap();
            let saved = serde_json::to_string(&resumed).unwrap();
            assert_no_recording(&saved);
            assert_no_recording(&format!("{resumed:?}"));
            assert!(saved.contains("public recording caption"));
            assert_eq!(saved.contains("this turn only"), direct);
            let next = runtime
                .runner_for_agent_with_model(&session, None, true)
                .run_turn("summarize the caption")
                .await
                .unwrap();
            assert_eq!(
                next.final_text.as_deref(),
                Some(if direct { "fallback" } else { "filler" })
            );
            let mut count = 0;
            while let Ok(event) = events.try_recv() {
                assert_no_recording(&serde_json::to_string(&event).unwrap());
                assert_no_recording(&format!("{event:?}"));
                if matches!(event,opencode_core::AgentEvent::ToolCallCompleted{ref call_id,..} if call_id=="clip_call")
                {
                    count += 1;
                }
            }
            assert_eq!(count, 1);
            let requests = h.mock.recorded_requests();
            assert_eq!(requests.len(), if direct { 2 } else { 3 });
            assert!(requests
                .iter()
                .any(|r| r.body.contains("public recording caption")));
            for req in requests {
                assert_no_recording(&req.body);
            }
            h.shutdown().await;
        }
    }
}
