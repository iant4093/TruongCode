//! Deterministic, offline integration tests for the MCP client and tool bridge (T2.F2).
//!
//! Stdio tests re-exec this same test binary (`current_exe`) as a mock JSON-RPC MCP server: the
//! `stdio_mock_server_entrypoint` test below becomes the child server when the
//! `OPENCODE_MCP_TEST_MODE` environment variable is present. Streamable HTTP tests run a local
//! `tokio::net::TcpListener` mock that validates protocol headers and can answer with JSON or SSE.
//! Nothing here touches the network beyond `127.0.0.1`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead as _, Write as _};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opencode_core::event::EventBus;
use opencode_core::file_tracker::{FileRecord, FileTracker};
use opencode_core::mode::AgentMode;
use opencode_core::permission::{
    engine::{PermissionEngine, PermissionMode},
    PermissionAction, PermissionDecision, PermissionEffect, PermissionError, PermissionRequest,
    PermissionRequester, PermissionRule, PermissionScope,
};
use opencode_core::snapshot::{SnapshotError, SnapshotManager, SnapshotRecord};
use opencode_core::tool::{Tool, ToolContext, ToolError};
use opencode_integrations::mcp::{
    namespaced_tool_name, render_instructions_section, sanitize_server_name, sanitize_tool_name,
    ListMcpResourcesTool, McpCatalogChange, McpCatalogChangeKind, McpError, McpManager,
    McpPromptRole, McpResourceSubscription, McpServerConfig, McpServerInstructions,
    McpServerOutcome, McpTransport, ReadMcpResourceTool, SubscribeMcpResourceTool,
    UnsubscribeMcpResourceTool, DEFAULT_STARTUP_TIMEOUT, LIST_MCP_RESOURCES_TOOL,
    MAX_INSTRUCTIONS_BYTES, MAX_INSTRUCTIONS_TOTAL_BYTES, MAX_PROMPT_TOTAL_BYTES,
    MAX_RESOURCE_READ_BYTES, READ_MCP_RESOURCE_TOOL, SUBSCRIBE_MCP_RESOURCE_TOOL,
    UNSUBSCRIBE_MCP_RESOURCE_TOOL,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[path = "mcp/cancellation.rs"]
mod cancellation;
#[path = "mcp/early.rs"]
mod early;
#[path = "mcp/events.rs"]
mod events;
#[path = "mcp/poll.rs"]
mod poll;
#[path = "mcp/progress.rs"]
mod progress;
#[path = "mcp/renewal.rs"]
mod renewal;
#[path = "mcp/roots.rs"]
mod roots;
#[path = "mcp/skill_catalog.rs"]
mod skill_catalog;
#[path = "mcp/skill_resources.rs"]
mod skill_resources;
#[path = "mcp/skills.rs"]
mod skills;
#[path = "mcp/stdio_replies.rs"]
mod stdio_replies;
#[path = "mcp/timeouts.rs"]
mod timeouts;

const MOCK_ENTRY_TEST: &str = "stdio_mock_server_entrypoint";
const MOCK_MODE_ENV: &str = "OPENCODE_MCP_TEST_MODE";
const MOCK_LABEL_ENV: &str = "OPENCODE_MCP_TEST_LABEL";
const MOCK_ECHO_ENV: &str = "OPENCODE_MCP_TEST_ECHO";
/// Like a provider key (`*_API_KEY`): must be scrubbed from stdio children unless the
/// trusted server config explicitly sets it.
const MOCK_SCRUB_ENV: &str = "TRUONGCODE_MCP_TEST_ONLY_API_KEY";
const MOCK_LIFELINE_ENV: &str = "OPENCODE_MCP_TEST_LIFELINE";

const EXPECTED_MIXED: &str = concat!(
    "first line\n",
    "second line\n",
    "[image: image/png, 8 base64 chars]\n",
    "[resource: file:///tmp/demo.txt]\nresource body\n",
    "[resource: file:///tmp/blob.bin, application/octet-stream, 8 base64 chars]\n",
    "[resource link: file:///tmp/link.md (link docs)]",
);

const SMALL_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Mock stdio MCP server (runs inside a re-executed copy of this test binary)
// ---------------------------------------------------------------------------

/// Entry point for the mock stdio server.
///
/// When `OPENCODE_MCP_TEST_MODE` is set this function takes over the process, speaks
/// newline-delimited JSON-RPC on stdin/stdout and exits; otherwise it is a no-op passing test.
#[test]
fn stdio_mock_server_entrypoint() {
    let Ok(mode) = std::env::var(MOCK_MODE_ENV) else {
        return;
    };
    run_mock_stdio_server(&mode);
    std::process::exit(0);
}

fn run_mock_stdio_server(mode: &str) {
    let label = std::env::var(MOCK_LABEL_ENV).unwrap_or_else(|_| "mock".to_owned());
    // Holding this TCP connection open proves the child process is alive; the OS closes it when
    // the process exits (including SIGKILL), which the parent test uses as a cross-platform
    // liveness probe.
    let lifeline = std::env::var(MOCK_LIFELINE_ENV)
        .ok()
        .and_then(|address| std::net::TcpStream::connect(address).ok());

    if mode == "early_catalog" {
        return early::stdio();
    }
    if mode.starts_with("roots_") {
        roots::serve(mode, lifeline.unwrap());
        return;
    }
    if mode == "crash" {
        std::process::exit(1);
    }
    if mode == "slow_init" {
        loop {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    if mode == "stderr_flood" {
        // Far more than a typical pipe buffer: without the parent's stderr drain task this would
        // block forever before the server ever reads stdin.
        for index in 0..2048 {
            eprintln!("mock stderr flood {index}: {}", "x".repeat(200));
        }
    }

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    // T87: `live*` modes start with a small catalog, then push the four catalog/resource
    // notifications right after the first `tools/call` and serve the updated lists afterwards.
    let live = matches!(
        mode,
        "live"
            | "live_broken"
            | "live_slow"
            | "live_idle_exit"
            | "live_drop_call"
            | "live_visibility"
            | "live_collisions"
            | "live_schema"
            | "live_same"
            | "live_order"
    );
    let mut live_changed = false;
    let mut replies = stdio_replies::Peer::default();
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
        if matches!(mode, "cancel_legacy" | "cancel_modern")
            && matches!(
                method,
                "tools/call" | "events/poll" | "notifications/cancelled"
            )
        {
            let mut wire = lifeline.as_ref().unwrap();
            writeln!(wire, "{message}").unwrap();
            if method == "notifications/cancelled" {
                // Even a late server response to an abandoned call must not
                // be attributed to the next waiting future.
                let late = rpc_result(
                    &message["params"]["requestId"],
                    json!({"content":[{"type":"text","text":"late"}]}),
                );
                writeln!(out, "{late}").unwrap();
                out.flush().unwrap();
                continue;
            }
            if message["params"]["arguments"]["hold"] == true {
                continue;
            }
        }
        // Notifications (`notifications/initialized`) have no `id` and need no response.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        if mode == "late_discovery" && matches!(method, "server/discover" | "initialize") {
            // Relay only the handshake to the parent on this process's
            // lifeline. A blank reply deliberately leaves that probe pending.
            let mut control = lifeline.as_ref().unwrap();
            writeln!(control, "{trimmed}").unwrap();
            let mut reply = String::new();
            std::io::BufReader::new(control)
                .read_line(&mut reply)
                .unwrap();
            if !reply.trim().is_empty() {
                write!(out, "{reply}").unwrap();
                out.flush().unwrap();
            }
            continue;
        }
        if mode == "modern"
            && method == "tools/call"
            && params["arguments"]["place"]["label"] == "tc-progress"
        {
            for frame in progress::samples(&params) {
                writeln!(out, "{frame}").unwrap();
            }
            out.flush().unwrap();
        }
        if mode == "live_drop_call" && method == "tools/call" {
            // Retire before replying, even with a queued catalog refresh.
            let _ = writeln!(out, "{}", live_notifications()[0]);
            let _ = out.flush();
            break;
        }
        let response = if matches!(
            mode,
            "app"
                | "no_app"
                | "app_modern"
                | "app_resources"
                | "app_legacy"
                | "app_modern_gateway"
                | "app_legacy_gateway"
                | "app_bad_resources"
        ) {
            app_reply(mode, &id, method, &params)
        } else if mode == "event_pages" && method == "events/list" {
            let page = params["cursor"]
                .as_str()
                .unwrap_or("0")
                .parse::<usize>()
                .unwrap();
            rpc_result(
                &id,
                json!({"resultType":"complete","events":[{
                "name":format!("page-{page}"),"delivery":["poll"],"inputSchema":{},"payloadSchema":{}
            }],"nextCursor":(page + 1).to_string()}),
            )
        } else if matches!(
            mode,
            "event_shapes" | "event_pages" | "event_hidden" | "event_bad_cursor"
        ) {
            let mut reply = modern_reply(&id, method, &params);
            if method == "events/list" && params.get("cursor").is_none() {
                match mode {
                    "event_hidden" => reply["result"]["annotations"] = json!({"audience":["user"]}),
                    "event_bad_cursor" => reply["result"]["nextCursor"] = json!(["private"]),
                    _ => events::add_event_cases(&mut reply["result"]["events"]),
                }
            }
            reply
        } else if mode == "modern_schema" {
            let mut reply = modern_reply(&id, method, &params);
            if method == "tools/list" {
                let tools = reply["result"]["tools"].as_array_mut().unwrap();
                tools[0]["inputSchema"]["required"] = json!(["place", "count"]);
                // An invalid routing annotation for a duplicate original
                // name cannot be bypassed using a second descriptor.
                tools.push(live_tool("ambiguous"));
            }
            reply
        } else if matches!(mode, "modern" | "cancel_modern" | "late_discovery") {
            modern_reply(&id, method, &params)
        } else if live {
            live_response(mode, &id, method, &params, live_changed)
        } else {
            match method {
                "initialize" => rpc_result(&id, mock_initialize_response(mode)),
                "tools/list" => mock_tools_list_response(&id, mode, &params),
                "tools/call" if mode == "pdf_result" => rpc_result(&id, documents::inline(&params)),
                "tools/call" if mode == "recording_result" => {
                    rpc_result(&id, recordings::inline(&params))
                }
                "tools/call" if mode == "image_result" => rpc_result(&id, images::result(&params)),
                "tools/call" if mode == "legacy_form" => rpc_result(&id, forms::reply(&params)),
                "tools/call" => mock_tools_call_response(&id, &params, &label),
                "prompts/list" => mock_prompts_list_response(&id, mode, &params),
                "prompts/get" => mock_prompts_get_response(&id, &params, &label),
                "resources/list" => mock_resources_list_response(&id, mode, &params),
                "resources/templates/list" => mock_resource_templates_response(&id, mode),
                "resources/read" => mock_resources_read_response(&id, mode, &params),
                other => rpc_error(&id, -32601, &format!("unknown method: {other}")),
            }
        };
        if mode == "framing" && method == "tools/call" {
            replies.send(&mut out, &id, &params, &response);
            out.flush().unwrap();
            continue;
        }
        let _ = writeln!(out, "{response}");
        let _ = out.flush();
        if mode == "live_idle_exit" && method == "resources/subscribe" {
            // The parent waits for the success response before requesting
            // EOF. No MCP request is in flight when this process exits.
            let mut connection = lifeline.as_ref().unwrap();
            std::io::Read::read_exact(&mut connection, &mut [0]).unwrap();
            break;
        }
        if live && method == "tools/call" && !live_changed {
            live_changed = true;
            let mut changes = live_notifications();
            if matches!(mode, "live_same" | "live_order") {
                // A prompt change follows the tool list and acts as a
                // barrier, without changing the public resource inventory.
                changes.truncate(2);
            }
            for notification in changes {
                let _ = writeln!(out, "{notification}");
            }
            let _ = out.flush();
        }
    }
    drop(lifeline);
}

fn rpc_result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn text_result(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": false })
}

fn error_result(text: impl Into<String>) -> Value {
    json!({ "content": [{ "type": "text", "text": text.into() }], "isError": true })
}

fn mixed_content() -> Value {
    json!({
        "content": [
            { "type": "text", "text": "first line" },
            { "type": "text", "text": "second line" },
            { "type": "image", "mimeType": "image/png", "data": "QUJDRA==" },
            {
                "type": "resource",
                "resource": {
                    "uri": "file:///tmp/demo.txt",
                    "mimeType": "text/plain",
                    "text": "resource body",
                },
            },
            {
                "type": "resource",
                "resource": {
                    "uri": "file:///tmp/blob.bin",
                    "mimeType": "application/octet-stream",
                    "blob": "QUJDRA==",
                },
            },
            {
                "type": "resource_link",
                "uri": "file:///tmp/link.md",
                "name": "link docs",
                "mimeType": "text/markdown",
            },
        ],
        "isError": false,
    })
}

fn mock_tools(mode: &str) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "name": "echo",
            "description": "Echo text back.",
            "inputSchema": {
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"],
            },
        }),
        json!({
            "name": "fail",
            "description": "Return an isError result.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "mixed",
            "description": "Return mixed content items.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "whereami",
            "description": "Report cwd and a test environment variable.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "rpc_error",
            "description": "Return a JSON-RPC error.",
            "inputSchema": { "type": "object", "properties": {} },
        }),
        json!({
            "name": "slow",
            "description": "Sleep for the requested number of milliseconds.",
            "inputSchema": {
                "type": "object",
                "properties": { "ms": { "type": "integer" } },
            },
        }),
        json!({
            "name": "Upper-Case.Tool",
            "description": "A tool whose name needs sanitization.",
            "inputSchema": {
                "type": "object",
                "properties": { "value": { "type": "string" } },
            },
        }),
    ];
    if mode == "dupe" {
        tools.push(json!({
            "name": "Dup.Tool",
            "description": "First of two tools whose sanitized names collide.",
            "inputSchema": { "type": "object", "properties": {} },
        }));
        tools.push(json!({
            "name": "Dup/Tool",
            "description": "Second of two tools whose sanitized names collide.",
            "inputSchema": { "type": "object", "properties": {} },
        }));
        tools.push(json!({
            "name": "Dup-Tool",
            "description": "Case and hyphen are preserved, so this does not collide.",
            "inputSchema": { "type": "object", "properties": {} },
        }));
        tools.push(json!({
            "name": "dup_tool",
            "description": "Lowercase name; preserved case keeps it distinct.",
            "inputSchema": { "type": "object", "properties": {} },
        }));
    }
    tools
}

fn mock_tools_list_response(id: &Value, mode: &str, params: &Value) -> Value {
    if mode == "audiences" {
        return match params.get("cursor").and_then(Value::as_str) {
            None => rpc_result(
                id,
                json!({
                    "tools": [
                        live_tool("fallback"),
                        {"name":"shared","_meta":{"ui":{"visibility":["app","model"]}}},
                        {"name":"hidden","_meta":{"ui":{"visibility":["app"]}}},
                        {"name":"empty","_meta":{"ui":{"visibility":[]}}},
                        {"name":"conflict"},
                        {"name":"reverse","_meta":{"ui":{"visibility":["app"]}}}
                    ],
                    "nextCursor": "next",
                }),
            ),
            Some("next") => rpc_result(
                id,
                json!({"tools":[
                    {"name":"missing","_meta":{"ui":{"resourceUri":"ui://example/view"}}},
                    {"name":"model","_meta":{"ui":{"visibility":["model"]}}},
                    {"name":"conflict","_meta":{"ui":{"visibility":["app"]}}},
                    {"name":"reverse"},
                    {"name":"invalid","_meta":{"ui":{"visibility":"model"}}},
                    {"name":"malformed","_meta":{"ui":{"visibility":["model",null]}}},
                    {"name":"private","_meta":{"ui":{"visibility":null}}},
                ]}),
            ),
            Some(_) => rpc_error(id, -32602, "unexpected cursor"),
        };
    }
    if mode == "paged" {
        let normal = mock_tools("normal");
        return match params.get("cursor").and_then(Value::as_str) {
            None => rpc_result(
                id,
                json!({
                    "tools": [normal[0].clone(), normal[1].clone()],
                    "nextCursor": "page-2",
                }),
            ),
            Some("page-2") => rpc_result(
                id,
                json!({ "tools": [normal[2].clone(), normal[6].clone()] }),
            ),
            Some(other) => rpc_error(id, -32602, &format!("unknown cursor: {other}")),
        };
    }
    rpc_result(id, json!({ "tools": mock_tools(mode) }))
}

fn mock_tools_call_response(id: &Value, params: &Value, label: &str) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    match name {
        "echo" => {
            let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
            rpc_result(id, text_result(format!("echo[{label}]: {text}")))
        }
        "fail" => rpc_result(id, error_result(format!("boom from {label}"))),
        "mixed" => rpc_result(id, mixed_content()),
        "whereami" => {
            let cwd = std::env::current_dir()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "<unknown>".to_owned());
            let echo = std::env::var(MOCK_ECHO_ENV).unwrap_or_else(|_| "unset".to_owned());
            let api_key = std::env::var(MOCK_SCRUB_ENV).unwrap_or_else(|_| "unset".to_owned());
            rpc_result(
                id,
                text_result(format!("cwd={cwd}\nenv={echo}\napi_key={api_key}")),
            )
        }
        "rpc_error" => rpc_error(id, -32000, &format!("kaboom from {label}")),
        "slow" => {
            let millis = arguments.get("ms").and_then(Value::as_u64).unwrap_or(1000);
            std::thread::sleep(Duration::from_millis(millis));
            rpc_result(id, text_result(format!("slow[{label}]: done")))
        }
        "Upper-Case.Tool" => {
            let value = arguments.get("value").and_then(Value::as_str).unwrap_or("");
            rpc_result(
                id,
                text_result(format!("called Upper-Case.Tool with {value}")),
            )
        }
        "Dup.Tool" => rpc_result(id, text_result(format!("dup first from {label}"))),
        "Dup/Tool" => rpc_result(id, text_result(format!("dup second from {label}"))),
        "Dup-Tool" => rpc_result(id, text_result(format!("dup hyphen from {label}"))),
        "dup_tool" => rpc_result(id, text_result(format!("dup lower from {label}"))),
        other => rpc_error(id, -32602, &format!("unknown tool: {other}")),
    }
}

// --- T87 live catalog mock (notifications + subscriptions) -----------------

fn app_reply(mode: &str, id: &Value, method: &str, params: &Value) -> Value {
    let offered = mode != "no_app";
    let modern = matches!(mode, "app_modern" | "app_modern_gateway");
    if method == "initialize" || modern {
        let caps = if modern {
            &params["_meta"]["io.modelcontextprotocol/clientCapabilities"]
        } else {
            &params["capabilities"]
        };
        let extension = &caps["extensions"]["io.modelcontextprotocol/ui"];
        if (offered && extension["mimeTypes"] != json!(["text/html;profile=mcp-app"]))
            || (!offered && !extension.is_null())
            || (modern && !caps["extensions"]["io.modelcontextprotocol/events"].is_object())
        {
            return rpc_error(id, -32001, "invalid UI offer");
        }
    }
    let uri = "ui://weather/widget";
    let mut body = match method {
        "server/discover" if mode == "app_modern_gateway" => {
            json!({"supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}})
        }
        "server/discover" if modern => {
            json!({"supportedVersions":["2026-07-28"],"capabilities":{"tools":{},"resources":{}}})
        }
        "initialize" if matches!(mode, "app_resources" | "app_legacy" | "app_bad_resources") => {
            let mut hello = mock_initialize_response("app");
            hello["capabilities"]["resources"] = if mode == "app_bad_resources" {
                json!(true)
            } else {
                json!({})
            };
            hello
        }
        // Preserve tools-only initialization for the gateway case.
        "initialize" if !modern => mock_initialize_response("app"),
        "tools/list" if mode == "app_legacy_gateway" && params.get("cursor").is_none() => {
            json!({"tools":[{"name":"appOnly","_meta":{"ui":{"visibility":["app"]}}}],"nextCursor":"more"})
        }
        "tools/list" => json!({"tools":[
            {"name":"report","inputSchema":{"type":"object","properties":{}},"_meta":{"ui":{"resourceUri":uri}}},
            {"name":"web","inputSchema":{"type":"object","properties":{}},"_meta":{"ui":{"resourceUri":"https://example.invalid/never"}}},
            {"name":"secret","inputSchema":{"type":"object","properties":{}},"_meta":{"ui":{"resourceUri":uri,"visibility":["app"]}}}
        ]}),
        "tools/call" if params["arguments"]["fail"] == true => error_result("not ready"),
        "tools/call" => json!({"content":[{"type":"text","text":"model fallback"}],
            "structuredContent":{"temperature":10}, "_meta":{"private":"view-only"}}),
        "resources/read" if params["uri"] == uri => json!({"contents":[{
            "uri":uri, "mimeType":"text/html;profile=mcp-app","text":"<h1>Local app</h1>"
        }]}),
        "resources/list" => json!({"resources":[]}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        _ => return rpc_error(id, -32601, "not available"),
    };
    if method == "tools/list"
        && matches!(mode, "app_legacy" | "app_legacy_gateway")
        && body["tools"][0]["name"] == "report"
    {
        body["tools"][0]["_meta"] = json!({"ui/resourceUri":uri});
    }
    if modern {
        body["resultType"] = json!("complete");
    }
    rpc_result(id, body)
}

fn live_tool(name: &str) -> Value {
    json!({
        "name": name,
        "description": format!("Live mock tool {name}."),
        "inputSchema": { "type": "object", "properties": {} },
    })
}

fn live_prompt(name: &str) -> Value {
    json!({
        "name": name,
        "description": format!("Live mock prompt {name}"),
        "arguments": [{ "name": "topic", "required": false }],
    })
}

fn live_resource(uri: &str, name: &str) -> Value {
    json!({
        "uri": uri,
        "name": name,
        "mimeType": "text/plain",
    })
}

fn live_notifications() -> Vec<Value> {
    vec![
        json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }),
        json!({ "jsonrpc": "2.0", "method": "notifications/prompts/list_changed" }),
        json!({ "jsonrpc": "2.0", "method": "notifications/resources/list_changed" }),
        // Unknown, cancelled/progress and malformed notifications must be ignored without
        // breaking the connection or replacing caches.
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/resources/updated",
            "params": { "uri": 42 }
        }),
        json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 99 } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": { "progress": 1 } }),
        json!({ "jsonrpc": "2.0", "method": "notifications/unknown/thing", "params": {} }),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/resources/updated",
            "params": { "uri": "file:///new.txt" }
        }),
    ]
}

/// Responses for the `live*` mock modes. `changed` is `false` until the first `tools/call` has
/// been answered and the notifications pushed; afterwards the lists grow and (for `live_broken`)
/// every refresh answers an RPC error so the old cache must be kept.
fn live_response(mode: &str, id: &Value, method: &str, params: &Value, changed: bool) -> Value {
    match method {
        "initialize" => rpc_result(
            id,
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                "serverInfo": { "name": "live-mock", "version": "0.1.0" },
                "instructions": "Live mock server instructions.",
            }),
        ),
        "tools/list" => {
            if changed && mode == "live_broken" {
                return rpc_error(id, -32000, "tools/list refresh failed");
            }
            if matches!(mode, "live_same" | "live_order") {
                let mut ping = live_tool("ping");
                // Required names are a set, unlike the ordered tool list.
                let required = if changed {
                    json!(["x", "y"])
                } else {
                    json!(["y", "x"])
                };
                ping["inputSchema"] = json!({
                    "type":"object","properties":{"x":{"type":"string"},"y":{"type":"integer"}},
                    "required":required
                });
                let mut tools = vec![ping, live_tool("pong")];
                if mode == "live_order" && changed {
                    tools.reverse();
                }
                return rpc_result(id, json!({"tools":tools}));
            }
            if mode == "live_schema" {
                let order = if changed {
                    json!(["x", "y"])
                } else {
                    json!(["y", "x"])
                };
                let mut retained = live_tool("ping");
                retained["inputSchema"] = json!({
                    "type":"object","properties":{"y":{"type":"integer"},"x":{"type":"string"}},
                    "required":order
                });
                let mut altered = live_tool("pong");
                altered["inputSchema"] = json!({
                    "type":"object","properties":{"values":{"enum":order}}
                });
                let malformed = json!({"name":"ambiguous","inputSchema":{"required":"x"}});
                return rpc_result(
                    id,
                    json!({"tools":[retained,altered,malformed,live_tool("ambiguous")]}),
                );
            }
            if mode == "live_collisions" {
                let mut first = live_tool("read.data");
                if changed {
                    first["_meta"] = json!({"ui":{"visibility":["app"]}});
                }
                return rpc_result(
                    id,
                    json!({"tools":[first, live_tool("read/data"), live_tool("ping")]}),
                );
            }
            if mode == "live_visibility" {
                let mut ping = live_tool("ping");
                let mut changed_tool = live_tool("other");
                if changed {
                    ping["_meta"] = json!({"ui":{"visibility":["app"]}});
                    changed_tool["description"] = json!("new operation");
                }
                return rpc_result(id, json!({"tools":[ping, live_tool("pong"), changed_tool]}));
            }
            if changed && mode == "live_slow" {
                std::thread::sleep(Duration::from_millis(450));
            }
            let tools = if changed {
                vec![live_tool("ping"), live_tool("pong")]
            } else {
                vec![live_tool("ping")]
            };
            rpc_result(id, json!({ "tools": tools }))
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            match name {
                "ping" => rpc_result(id, text_result("pong")),
                "pong" => rpc_result(id, text_result("ping")),
                other => rpc_error(id, -32602, &format!("unknown tool: {other}")),
            }
        }
        "prompts/list" => {
            if changed && mode == "live_broken" {
                return rpc_error(id, -32000, "prompts/list refresh failed");
            }
            let prompts = if changed {
                vec![live_prompt("review"), live_prompt("summary")]
            } else {
                vec![live_prompt("review")]
            };
            rpc_result(id, json!({ "prompts": prompts }))
        }
        "prompts/get" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if name != "review" && name != "summary" {
                return rpc_error(id, -32602, &format!("unknown prompt: {name}"));
            }
            rpc_result(
                id,
                json!({
                    "messages": [{
                        "role": "user",
                        "content": { "type": "text", "text": format!("Live prompt {name} body.") }
                    }]
                }),
            )
        }
        "resources/list" => {
            if changed && mode == "live_broken" {
                return rpc_error(id, -32000, "resources/list refresh failed");
            }
            let resources = if changed {
                vec![
                    live_resource("file:///demo.txt", "demo"),
                    live_resource("file:///new.txt", "new"),
                ]
            } else {
                vec![live_resource("file:///demo.txt", "demo")]
            };
            rpc_result(id, json!({ "resources": resources }))
        }
        "resources/templates/list" => {
            if changed && mode == "live_broken" {
                return rpc_error(id, -32000, "resources/templates/list refresh failed");
            }
            let templates = if changed {
                vec![json!({
                    "uriTemplate": "file:///{name}.txt",
                    "name": "live-template",
                    "mimeType": "text/plain",
                })]
            } else {
                Vec::new()
            };
            rpc_result(id, json!({ "resourceTemplates": templates }))
        }
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            let text = match uri {
                "file:///demo.txt" => "demo resource body",
                "file:///new.txt" => "new resource body",
                other => return rpc_error(id, -32602, &format!("unknown resource URI: {other}")),
            };
            rpc_result(
                id,
                json!({
                    "contents": [{ "uri": uri, "mimeType": "text/plain", "text": text }]
                }),
            )
        }
        "resources/subscribe" | "resources/unsubscribe" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            if matches!(uri, "file:///demo.txt" | "file:///new.txt") {
                rpc_result(id, json!({}))
            } else {
                rpc_error(id, -32602, &format!("unknown resource URI: {uri}"))
            }
        }
        other => rpc_error(id, -32601, &format!("unknown method: {other}")),
    }
}

// --- T57 mock extras (prompts, resources, instructions) -------------------

fn mock_initialize_response(mode: &str) -> Value {
    let capabilities = match mode {
        "extras" | "extras_big" | "extras_unsupported" | "extras_broken_resources" => {
            json!({ "tools": {}, "prompts": {}, "resources": {} })
        }
        "extras_no_resources" => json!({ "tools": {}, "prompts": {} }),
        _ => json!({ "tools": {} }),
    };
    let mut result = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": capabilities,
        "serverInfo": { "name": "mock-stdio", "version": "0.1.0" },
    });
    match mode {
        "extras" | "extras_unsupported" | "extras_broken_resources" | "extras_no_resources" => {
            result["instructions"] = json!("Follow the demo server instructions.\nSecond line.");
        }
        "extras_big" => {
            result["instructions"] = json!(format!("BIGINSTRUCTIONS:{}", "x".repeat(20_000)));
        }
        _ => {}
    }
    result
}

fn mock_prompts_list_response(id: &Value, mode: &str, params: &Value) -> Value {
    if mode == "extras_unsupported" {
        return rpc_error(id, -32601, "Method not found: prompts/list");
    }
    match params.get("cursor").and_then(Value::as_str) {
        None => rpc_result(
            id,
            json!({
                "prompts": [
                    {
                        "name": "review",
                        "title": "Code Review",
                        "description": "Review a topic with the demo server",
                        "arguments": [
                            { "name": "topic", "description": "What to review", "required": true },
                            { "name": "style", "description": "short or long" }
                        ]
                    },
                    { "name": "ping", "description": "A prompt with no arguments" }
                ],
                "nextCursor": "prompts-2"
            }),
        ),
        Some("prompts-2") => rpc_result(
            id,
            json!({
                "prompts": [
                    { "name": "huge", "description": "A prompt with oversized content" },
                    { "name": "slow", "description": "A prompt that answers slowly" },
                    { "name": "", "description": "malformed entry without a name" }
                ]
            }),
        ),
        Some(other) => rpc_error(id, -32602, &format!("unknown cursor: {other}")),
    }
}

fn mock_prompts_get_response(id: &Value, params: &Value, label: &str) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(json!({}));
    match name {
        "review" => {
            let topic = args.get("topic").and_then(Value::as_str).unwrap_or("");
            if matches!(topic, "hidden-prompt" | "mixed-prompt") {
                let mut messages = vec![
                    json!({"role":"user","content":{"type":"text","text":"private content","annotations":{"audience":["user"]}}}),
                    json!({"role":"assistant","_meta":{"ui":{"visibility":["app"]}},"content":{"type":"text","text":"private message"}}),
                    json!({"role":"user","content":{"type":"resource","resource":{"uri":"file:///private","text":"private embedded notes","_meta":{"ui":{"visibility":["app"]}}}}}),
                    json!({"role":"user","content":{"type":"resource_link","uri":"ui://private","name":"private view"}}),
                    json!({"role":"user","content":{"type":"text","text":"private text","annotations":{"audience":["assistant",false]}}}),
                ];
                if topic == "mixed-prompt" {
                    messages.push(json!({"role":"assistant","content":{"type":"text","text":"public","annotations":{"audience":["assistant"]},"_meta":{"hidden":"private metadata"}}}));
                }
                return rpc_result(id, json!({"messages":messages}));
            }
            let style = args
                .get("style")
                .and_then(Value::as_str)
                .unwrap_or("default");
            rpc_result(
                id,
                json!({
                    "description": "Review prompt result",
                    "messages": [
                        { "role": "user", "content": { "type": "text", "text": format!("Review \"{topic}\" (style: {style}) with the demo server.") } },
                        { "role": "assistant", "content": { "type": "text", "text": "Assistant checklist: be precise." } },
                        { "role": "user", "content": { "type": "image", "mimeType": "image/png", "data": "QUJDRA==" } },
                        { "role": "user", "content": { "type": "resource", "resource": { "uri": "file:///prompt-notes.txt", "mimeType": "text/plain", "text": format!("Embedded prompt notes for {topic}") } } },
                        { "role": "user", "content": { "type": "resource", "resource": { "uri": "file:///prompt-blob.bin", "mimeType": "application/octet-stream", "blob": "QUJDRA==" } } }
                    ]
                }),
            )
        }
        "ping" => rpc_result(
            id,
            json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": format!("pong from {label}") } }] }),
        ),
        "huge" => rpc_result(
            id,
            json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": format!("HUGE:{}", "é".repeat(30_000)) } }] }),
        ),
        "slow" => {
            std::thread::sleep(Duration::from_millis(500));
            rpc_result(
                id,
                json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": "slow prompt done" } }] }),
            )
        }
        other => rpc_error(id, -32602, &format!("unknown prompt: {other}")),
    }
}

fn mock_resources_list_response(id: &Value, mode: &str, params: &Value) -> Value {
    if mode == "extras_unsupported" {
        return rpc_error(id, -32601, "Method not found: resources/list");
    }
    if mode == "extras_broken_resources" {
        return rpc_error(id, -32000, "resources backend unavailable");
    }
    match params.get("cursor").and_then(Value::as_str) {
        None => rpc_result(
            id,
            json!({
                "resources": [
                    {
                        "uri": "file:///notes.md",
                        "name": "notes",
                        "title": "Project Notes",
                        "description": "Notes for the demo",
                        "mimeType": "text/markdown"
                    },
                    {
                        "uri": "file:///blob.bin",
                        "name": "blob",
                        "mimeType": "application/octet-stream",
                        "size": 8
                    }
                ],
                "nextCursor": "resources-2"
            }),
        ),
        Some("resources-2") => rpc_result(
            id,
            json!({
                "resources": [
                    { "uri": "file:///big.txt", "name": "big", "mimeType": "text/plain" },
                    { "uri": "file:///no-name" }
                ]
            }),
        ),
        Some(other) => rpc_error(id, -32602, &format!("unknown cursor: {other}")),
    }
}

fn mock_resource_templates_response(id: &Value, mode: &str) -> Value {
    if mode == "extras_unsupported" || mode == "extras_broken_resources" {
        return rpc_error(id, -32601, "Method not found: resources/templates/list");
    }
    rpc_result(
        id,
        json!({
            "resourceTemplates": [
                {
                    "uriTemplate": "file:///{name}",
                    "name": "file template",
                    "description": "Read a named demo file",
                    "mimeType": "text/plain"
                }
            ]
        }),
    )
}

fn mock_resources_read_response(id: &Value, mode: &str, params: &Value) -> Value {
    if mode == "extras_unsupported" {
        return rpc_error(id, -32601, "Method not found: resources/read");
    }
    let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
    match uri {
        "fixture:///diagram" => rpc_result(id, images::resource_diagram()),
        "fixture:///manual" => rpc_result(id, documents::manual(uri)),
        "fixture:///recording" | "fixture:///clipped" => rpc_result(id, recordings::read(uri)),
        "file:///notes.md" => rpc_result(
            id,
            json!({ "contents": [{ "uri": uri, "mimeType": "text/markdown", "text": "# Notes\nhello from demo" }] }),
        ),
        "file:///blob.bin" => rpc_result(
            id,
            json!({ "contents": [{ "uri": uri, "mimeType": "application/octet-stream", "blob": "QUJDRA==" }] }),
        ),
        "file:///big.txt" => rpc_result(
            id,
            json!({ "contents": [{ "uri": uri, "mimeType": "text/plain", "text": "é".repeat(40_000) }] }),
        ),
        "file:///multi" => rpc_result(
            id,
            json!({ "contents": [
                { "uri": uri, "mimeType": "text/plain", "text": "first part" },
                { "uri": "file:///multi.bin", "mimeType": "application/octet-stream", "blob": "QUJDRA==" }
            ] }),
        ),
        "file:///missing" => rpc_error(id, -32002, "resource not found: file:///missing"),
        other => rpc_error(id, -32602, &format!("unknown resource URI: {other}")),
    }
}

/// Build a stdio config that spawns a re-executed copy of this test binary as a mock MCP server.
fn stdio_config(name: &str, mode: &str, cwd: Option<&Path>) -> McpServerConfig {
    let executable = std::env::current_exe().expect("current test executable");
    let mut config = McpServerConfig::stdio(name, executable.display().to_string());
    config.args = vec![
        "--exact".to_owned(),
        MOCK_ENTRY_TEST.to_owned(),
        "--nocapture".to_owned(),
        "--format".to_owned(),
        "terse".to_owned(),
        "--test-threads=1".to_owned(),
    ];
    config.env.insert(MOCK_MODE_ENV.to_owned(), mode.to_owned());
    config
        .env
        .insert(MOCK_LABEL_ENV.to_owned(), name.to_owned());
    config.cwd = cwd.map(|path| path.display().to_string());
    config
}

// ---------------------------------------------------------------------------
// Mock Streamable HTTP MCP server
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl RecordedHttpRequest {
    fn header(&self, name: &str) -> Option<&str> {
        let needle = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| *key == needle)
            .map(|(_, value)| value.as_str())
    }

    fn rpc_method(&self) -> Option<&str> {
        self.body.get("method").and_then(Value::as_str)
    }

    fn rpc_tool_name(&self) -> Option<&str> {
        self.body
            .get("params")
            .and_then(|params| params.get("name"))
            .and_then(Value::as_str)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HttpMode {
    /// Plain `application/json` responses.
    Json,
    /// The first test input returns a non-boolean tool outcome.
    MalformedToolStatus,
    /// The mock has read the tool POST before it loses all or part of its reply.
    LostToolReply,
    /// A legacy tool response closes after the initial SSE event.
    Resume,
    /// `text/event-stream` responses with a notification event, multi-line `data:` fields and a
    /// body split across two TCP writes.
    Sse,
    /// `tools/list` is paginated with an opaque cursor and answered as JSON.
    Paginated,
    /// `initialize` answers with HTTP 500.
    InitError,
    /// The `tools/list` request made with the first (expired) session answers HTTP 404;
    /// after the client re-initializes, requests succeed.
    SessionExpiredList,
    /// `tools/call` with the first (expired) session answers HTTP 404; after the client
    /// re-initializes, the retried call succeeds.
    SessionExpiredCall,
    /// Every `tools/call` answers HTTP 404, even after re-initialization; the client must
    /// retry at most once and surface the HTTP error.
    AlwaysExpiredCall,
    /// T57: prompts, resources, resource templates and server instructions over HTTP.
    Extras,
    /// Delay only the specified request. Other phases remain available.
    Delayed(&'static str),
    /// A second resource server sharing one URI and advertising a stale entry.
    AlternateResources,
    /// T57: the first `prompts/get` answers 404 (expired session); after re-initialization the
    /// retry succeeds.
    SessionExpiredPrompt,
    /// T57: the first `resources/read` answers 404 (expired session); after re-initialization
    /// the retry succeeds.
    SessionExpiredRead,
    /// The replacement reuses the ID but stops advertising resources.
    SessionDropsResources,
    /// Change one binding during a legacy session recovery.
    Renewal(renewal::Change),
    /// T87: `tools/call` answers with an SSE response that carries tools/prompts/resources
    /// `list_changed` notifications before the tool result; later list requests serve a grown
    /// catalog. The server advertises `listChanged` capabilities.
    LiveSse,
    /// A previously usable prompt publishes a malformed replacement.
    LivePromptSignature,
    PromptResponseShape,
    ResourceResponseShape,
    MethodNotFound404(&'static str),
    Ambiguous404,
    /// T87: like `LiveSse`, but the three `list_changed` notifications are pushed on the
    /// standalone `GET` SSE stream the client opens when the server advertises `listChanged`.
    LiveGet,
}

fn http_extras_mode(mode: HttpMode) -> bool {
    matches!(
        mode,
        HttpMode::Extras
            | HttpMode::Delayed(_)
            | HttpMode::AlternateResources
            | HttpMode::SessionExpiredPrompt
            | HttpMode::Renewal(_)
            | HttpMode::SessionExpiredRead
            | HttpMode::SessionDropsResources
            | HttpMode::LiveSse
            | HttpMode::LivePromptSignature
            | HttpMode::PromptResponseShape
            | HttpMode::ResourceResponseShape
            | HttpMode::MethodNotFound404(_)
            | HttpMode::LiveGet
    )
}

#[derive(Default)]
struct PromptGate {
    arrived: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

struct HttpMock {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
    shutdown: CancellationToken,
    task: JoinHandle<()>,
}

impl HttpMock {
    async fn start(mode: HttpMode) -> Self {
        Self::start_with_gate(mode, None).await
    }

    async fn start_with_gate(mode: HttpMode, prompt_gate: Option<Arc<PromptGate>>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock HTTP listener");
        let addr = listener.local_addr().expect("mock HTTP listener address");
        let requests: Arc<Mutex<Vec<RecordedHttpRequest>>> = Arc::new(Mutex::new(Vec::new()));
        let notified = Arc::new(AtomicBool::new(false));
        let shutdown = CancellationToken::new();
        let task = tokio::spawn({
            let shutdown = shutdown.clone();
            let requests = requests.clone();
            let notified = notified.clone();
            async move {
                loop {
                    tokio::select! {
                        _ = shutdown.cancelled() => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _)) = accepted else { break; };
                            let requests = requests.clone();
                            let notified = notified.clone();
                            if let Err(error) = handle_http_connection(stream, mode, requests, notified, prompt_gate.as_deref()).await {
                                eprintln!("mock HTTP connection error: {error}");
                            }
                        }
                    }
                }
            }
        });
        Self {
            addr,
            requests,
            shutdown,
            task,
        }
    }

    fn url(&self) -> String {
        format!("http://{}/mcp", self.addr)
    }

    fn config(&self, name: &str) -> McpServerConfig {
        let mut config = McpServerConfig::streamable_http(name, self.url());
        config
            .headers
            .insert("Authorization".to_owned(), "Bearer test-token".to_owned());
        config
            .headers
            .insert("X-Mock-Header".to_owned(), "mcp-test".to_owned());
        config
    }

    fn recorded(&self) -> Vec<RecordedHttpRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

fn http_tools() -> Vec<Value> {
    let mut tools = mock_tools("normal");
    tools.push(json!({
        "name": "http_error",
        "description": "Answer tools/call with HTTP 500.",
        "inputSchema": { "type": "object", "properties": {} },
    }));
    tools
}

fn http_tool_call_response(id: &Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    match name {
        "echo" => {
            let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
            rpc_result(id, text_result(format!("echo[http]: {text}")))
        }
        "fail" => rpc_result(id, error_result("boom from http")),
        "mixed" => rpc_result(id, mixed_content()),
        "rpc_error" => rpc_error(id, -32000, "kaboom from http"),
        "Upper-Case.Tool" => {
            let value = arguments.get("value").and_then(Value::as_str).unwrap_or("");
            rpc_result(
                id,
                text_result(format!("called Upper-Case.Tool with {value}")),
            )
        }
        other => rpc_error(id, -32602, &format!("unknown tool: {other}")),
    }
}

async fn resume_reply(
    stream: &mut TcpStream,
    original: &Value,
    gate: Option<&PromptGate>,
) -> std::io::Result<()> {
    let scenario = original["params"]["arguments"]["text"].as_str().unwrap();
    if let Some(gate) = gate.filter(|_| scenario != "profile") {
        gate.arrived.notify_one();
        tokio::time::timeout(SMALL_TIMEOUT, gate.release.notified())
            .await
            .map_err(|_| std::io::ErrorKind::TimedOut)?;
    }
    let mut headers = vec![("Content-Type", "text/event-stream")];
    let mut result = rpc_result(&original["id"], text_result("recovered"));
    match scenario {
        "refused" => return write_text(stream, 404, "Not Found", "PRIVATE_REFUSAL").await,
        "auth" => return write_text(stream, 401, "Unauthorized", "PRIVATE_AUTH").await,
        "redirect" => {
            return write_http_response(stream, 307, "Redirect", &[("Location", "/private")], &[])
                .await
        }
        "wrong id" => result["id"] = json!(90001),
        "other session" => headers.push(("Mcp-Session-Id", "PRIVATE_SESSION")),
        "other method" => result["method"] = json!("sampling/createMessage"),
        "mixed" => result["error"] = json!({"code":-32000,"message":"PRIVATE_ERROR"}),
        "wrong type" => headers[0].1 = "application/json",
        _ => {}
    }
    let mut body = format!("id: second\ndata: {result}\n\n");
    match scenario {
        "callback" => body.insert_str(
            0,
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
        ),
        "duplicate" => body.push_str(&format!("data: {result}\n\n")),
        "incomplete" => body.truncate(body.len() - 1),
        _ => {}
    }
    write_split_http_response(stream, 200, "OK", &headers, body.as_bytes()).await
}

async fn handle_http_connection(
    mut stream: TcpStream,
    mode: HttpMode,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
    notified: Arc<AtomicBool>,
    prompt_gate: Option<&PromptGate>,
) -> std::io::Result<()> {
    let Some(request) = read_http_request(&mut stream).await? else {
        return Ok(());
    };
    let http_method = request.method.clone();
    let rpc_method = request.rpc_method().map(str::to_owned).unwrap_or_default();
    let rpc_id = request.body.get("id").cloned();
    let rpc_params = request.body.get("params").cloned().unwrap_or(Value::Null);
    let authorized = request.header("authorization") == Some("Bearer test-token")
        && request.header("x-mock-header") == Some("mcp-test");
    let has_session = request.header("mcp-session-id") == Some("sess-test-123");
    let has_protocol = request.header("mcp-protocol-version") == Some("2025-06-18");
    let accepts_both = request
        .header("accept")
        .map(|value| value.contains("application/json") && value.contains("text/event-stream"))
        .unwrap_or(false);
    let content_type_ok = request
        .header("content-type")
        .map(|value| value.starts_with("application/json"))
        .unwrap_or(false);
    requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(request);
    let initialize_count = requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|prior| prior.rpc_method() == Some("initialize"))
        .count();
    if http_method == "DELETE" {
        let status = if has_session && authorized { 204 } else { 400 };
        return write_empty(&mut stream, status).await;
    }
    if !authorized {
        return write_text(&mut stream, 401, "Unauthorized", "missing bearer token").await;
    }
    if http_method == "GET" {
        if mode == HttpMode::Resume {
            let original = requests
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|r| r.rpc_method() == Some("tools/call"))
                .unwrap()
                .body
                .clone();
            return resume_reply(&mut stream, &original, prompt_gate).await;
        }
        // T87: the optional standalone SSE stream. Only `LiveGet` answers it; every other mode
        // keeps the pre-T87 405 so the client's event-stream task ends quietly.
        if mode != HttpMode::LiveGet {
            return write_text(&mut stream, 405, "Method Not Allowed", "method not allowed").await;
        }
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
        stream.write_all(head.as_bytes()).await?;
        stream.flush().await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        let mut body = String::new();
        for method in [
            "notifications/tools/list_changed",
            "notifications/prompts/list_changed",
            "notifications/resources/list_changed",
        ] {
            let note = json!({ "jsonrpc": "2.0", "method": method });
            body.push_str("event: message\n");
            body.push_str(&format!("data: {note}\n\n"));
        }
        stream.write_all(body.as_bytes()).await?;
        stream.flush().await?;
        notified.store(true, Ordering::SeqCst);
        return Ok(());
    }
    if http_method != "POST" {
        return write_text(&mut stream, 405, "Method Not Allowed", "method not allowed").await;
    }
    if !accepts_both {
        return write_text(
            &mut stream,
            406,
            "Not Acceptable",
            "accept must include application/json and text/event-stream",
        )
        .await;
    }
    if !content_type_ok {
        return write_text(
            &mut stream,
            415,
            "Unsupported Media Type",
            "content-type must be application/json",
        )
        .await;
    }
    if rpc_method != "initialize" && !has_session {
        return write_text(&mut stream, 400, "Bad Request", "missing mcp-session-id").await;
    }
    if rpc_method != "initialize" && !has_protocol {
        return write_text(
            &mut stream,
            400,
            "Bad Request",
            "missing mcp-protocol-version",
        )
        .await;
    }

    let Some(id) = rpc_id else {
        // Notification (`notifications/initialized`): accept without a body.
        return write_empty(&mut stream, 202).await;
    };
    if let Some(gate) = prompt_gate.filter(|_| {
        rpc_method == "prompts/get"
            || (mode == HttpMode::LostToolReply && rpc_method == "tools/call")
            || (mode == HttpMode::Renewal(renewal::Change::Paused)
                && initialize_count > 1
                && rpc_method == "tools/list")
    }) {
        gate.arrived.notify_one();
        tokio::time::timeout(SMALL_TIMEOUT, gate.release.notified())
            .await
            .map_err(|_| std::io::ErrorKind::TimedOut)?;
    }
    if matches!(mode, HttpMode::Delayed(method) if method == rpc_method) {
        tokio::time::sleep(Duration::from_millis(650)).await;
    }
    if mode == HttpMode::Resume
        && rpc_method == "tools/call"
        && rpc_params["arguments"]["text"] != "follow up"
    {
        let mut headers = vec![("Content-Type", "text/event-stream")];
        let primer = match rpc_params["arguments"]["text"].as_str() {
            Some("profile") => {
                if let Some(gate) = prompt_gate {
                    gate.arrived.notify_one();
                    tokio::time::timeout(SMALL_TIMEOUT, gate.release.notified())
                        .await
                        .map_err(|_| std::io::ErrorKind::TimedOut)?;
                }
                "id: p1\ndata:\n\n"
            }
            Some("stale") => {
                headers.push(("Mcp-Session-Id", "PRIVATE_CHANGED"));
                "id: p1\ndata:\n\n"
            }
            Some("retry later") => "retry: 60000\nid: p1\ndata:\n\n",
            Some("truncated") => "retry: 1\nid: p1\ndata:\n",
            Some("repeated id") => "id: p1\nid: p2\ndata:\n\n",
            Some("two primers") => "id: p1\ndata:\n\nid: p2\ndata:\n\n",
            Some("nonempty") => "id: p1\ndata: {}\n\n",
            Some("bad retry") => "retry: -1\nid: p1\ndata:\n\n",
            Some("bad id") => "id: x\tPRIVATE\ndata:\n\n",
            Some("crlf") => "event: message\r\nid: p1\r\ndata:\r\n\r\n",
            _ => "retry: 10\nid: p1\ndata:\n\n",
        };
        return write_split_http_response(&mut stream, 200, "OK", &headers, primer.as_bytes())
            .await;
    }
    if mode == HttpMode::LostToolReply && rpc_method == "tools/call" {
        let input = rpc_params["arguments"]["text"].as_str();
        match input {
            Some("no headers") => return Ok(()),
            Some("truncated JSON" | "truncated SSE") => {
                let kind = if input == Some("truncated JSON") {
                    "application/json"
                } else {
                    "text/event-stream"
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n\
                     Content-Length: 500\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(head.as_bytes()).await?;
                stream.write_all(b"PRIVATE_TRUNCATED").await?;
                return stream.flush().await;
            }
            Some("no response" | "unrelated reply" | "final frame") => {
                let body = match input {
                    Some("unrelated reply") => format!(
                        "data: {}\n\n",
                        rpc_error(&json!(90001), -32000, "PRIVATE_UNRELATED")
                    ),
                    Some("final frame") => {
                        format!("data: {}", http_tool_call_response(&id, &rpc_params))
                    }
                    _ => ": accepted\n\n".into(),
                };
                return write_http_response(
                    &mut stream,
                    200,
                    "OK",
                    &[("Content-Type", "text/event-stream")],
                    body.as_bytes(),
                )
                .await;
            }
            Some("refused") => {
                return write_text(&mut stream, 403, "Forbidden", "operation rejected").await
            }
            _ => {}
        }
    }
    if mode == HttpMode::Ambiguous404
        && rpc_method == "tools/call"
        && initialize_count == 1
        && rpc_params["arguments"]["text"] != "follow up"
    {
        let mut headers = vec![("Content-Type", "application/json")];
        let mut error = rpc_error(&id, -32601, "PRIVATE_METHOD_ERROR");
        let body = match rpc_params["arguments"]["text"].as_str().unwrap() {
            "array" => json!(["2.0", id, error["error"]]).to_string(),
            "nested" => {
                json!({"jsonrpc":"2.0","id":id,"error":[-32601,"PRIVATE_METHOD_ERROR",null]})
                    .to_string()
            }
            "wrong id" => rpc_error(&json!(90001), -32601, "PRIVATE_METHOD_ERROR").to_string(),
            "mixed" => {
                error["result"] = json!({});
                error.to_string()
            }
            "trailing" => format!("{error}oops"),
            "oversize" => format!("{error}{}", " ".repeat(16 * 1024)),
            "duplicate" => r#"{"error":"bad","error":"session_expired"}"#.into(),
            "unrelated" => r#"{"error":"other","error_description":"session expired"}"#.into(),
            "echo" => r#"{"error":"session_expired","result":{}}"#.into(),
            "non-json" => "session expired".into(),
            "different session" => {
                headers.push(("Mcp-Session-Id", "unrelated"));
                r#"{"error":"session_expired"}"#.into()
            }
            "ambiguous content" => {
                headers.push(("Content-Type", "text/plain"));
                r#"{"error":"session_expired"}"#.into()
            }
            "veto" => {
                headers.push(("X-Should-Retry", "false"));
                r#"{"error":"session_expired"}"#.into()
            }
            "empty" => {
                headers.clear();
                String::new()
            }
            "expiry" => {
                r#"{"error":"session_expired","error_description":"session expired"}"#.into()
            }
            _ => unreachable!(),
        };
        return write_http_response(&mut stream, 404, "Not Found", &headers, body.as_bytes()).await;
    }
    if matches!(mode, HttpMode::MethodNotFound404(method) if method == rpc_method)
        && (rpc_method != "tools/call" || rpc_params["arguments"]["text"] != "still connected")
        && (rpc_method != "tools/list" || initialize_count == 1)
    {
        if rpc_params["arguments"]["text"] == "expired first" && initialize_count == 1 {
            return write_text(&mut stream, 404, "Not Found", "session expired").await;
        }
        let mut body = rpc_error(&id, -32601, "PRIVATE_METHOD_ERROR")
            .to_string()
            .into_bytes();
        if rpc_method == "tools/list" {
            // An apparently valid prefix is not evidence of a complete rejection.
            body.resize(16 * 1024 + 1, b' ');
        }
        return write_http_response(
            &mut stream,
            404,
            "Not Found",
            &[
                ("Content-Type", "application/json"),
                ("Mcp-Session-Id", "wrong-session"),
            ],
            &body,
        )
        .await;
    }
    // 2025-06-18 session expiry: the first request after the initial handshake answers 404
    // while the original session id is still in use. A re-initialized session (second
    // `initialize`) is accepted.
    if initialize_count == 1
        && ((mode == HttpMode::SessionExpiredList && rpc_method == "tools/list")
            || (mode == HttpMode::SessionExpiredCall && rpc_method == "tools/call")
            || matches!(mode, HttpMode::Renewal(change) if change.expired()==rpc_method)
            || (mode == HttpMode::SessionExpiredPrompt && rpc_method == "prompts/get")
            || (matches!(
                mode,
                HttpMode::SessionExpiredRead | HttpMode::SessionDropsResources
            ) && rpc_method == "resources/read"))
    {
        return write_text(&mut stream, 404, "Not Found", "session expired").await;
    }
    if mode == HttpMode::AlwaysExpiredCall && rpc_method == "tools/call" {
        return write_text(&mut stream, 404, "Not Found", "session expired").await;
    }
    if rpc_method == "initialize" && mode == HttpMode::InitError {
        return write_text(
            &mut stream,
            500,
            "Internal Server Error",
            "mock initialize failure",
        )
        .await;
    }
    if rpc_method == "tools/call"
        && rpc_params.get("name").and_then(Value::as_str) == Some("http_error")
    {
        return write_text(
            &mut stream,
            500,
            "Internal Server Error",
            "upstream exploded",
        )
        .await;
    }

    let (mut response, session) = match rpc_method.as_str() {
        "initialize" => (
            rpc_result(
                &id,
                if matches!(
                    mode,
                    HttpMode::LiveSse | HttpMode::LiveGet | HttpMode::LivePromptSignature
                ) {
                    json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": {
                            "tools": { "listChanged": true },
                            "prompts": { "listChanged": true },
                            "resources": { "listChanged": true, "subscribe": true },
                        },
                        "serverInfo": { "name": "mock-http-live", "version": "0.1.0" },
                    })
                } else if mode == HttpMode::SessionDropsResources && initialize_count > 1 {
                    json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}},
                        "serverInfo":{"name":"gateway","version":"1"}})
                } else if http_extras_mode(mode) {
                    json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                        "serverInfo": { "name": "mock-http", "version": "0.1.0" },
                        "instructions": "HTTP demo server instructions.\nUse the remote resources.",
                    })
                } else {
                    json!({
                        "protocolVersion": "2025-06-18",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-http", "version": "0.1.0" },
                    })
                },
            ),
            Some("sess-test-123"),
        ),
        "tools/list" => {
            let result = if mode == HttpMode::Paginated {
                match rpc_params.get("cursor").and_then(Value::as_str) {
                    None => json!({
                        "tools": [http_tools()[0].clone(), http_tools()[1].clone()],
                        "nextCursor": "http-page-2",
                    }),
                    Some("http-page-2") => {
                        json!({ "tools": [http_tools()[2].clone(), http_tools()[6].clone()] })
                    }
                    Some(other) => {
                        return write_rpc_response(
                            &mut stream,
                            HttpMode::Json,
                            &rpc_error(&id, -32602, &format!("unknown cursor: {other}")),
                            None,
                        )
                        .await;
                    }
                }
            } else {
                let mut tools = http_tools();
                if matches!(
                    mode,
                    HttpMode::SessionExpiredRead | HttpMode::SessionDropsResources
                ) {
                    for tool in &mut tools {
                        if tool["name"] == "echo" {
                            tool["_meta"] = json!({"ui":{"resourceUri":"ui://echo/view"}});
                        }
                    }
                }
                json!({ "tools": tools })
            };
            (rpc_result(&id, result), None)
        }
        "tools/call"
            if mode == HttpMode::MalformedToolStatus
                && rpc_params["arguments"]["text"] == "malformed" =>
        {
            (
                rpc_result(
                    &id,
                    json!({
                        "isError":"true", "content":[
                            {"type":"text","text":"PRIVATE_ANSWER"},
                            {"type":"image","mimeType":"image/png","data":"PRIVATE_IMAGE"}
                        ],
                        "structuredContent":{"payload":"PRIVATE_STRUCTURE"}
                    }),
                ),
                None,
            )
        }
        "tools/call" => (http_tool_call_response(&id, &rpc_params), None),
        "resources/subscribe" if matches!(mode, HttpMode::Renewal(_)) => {
            (rpc_result(&id, json!({})), None)
        }
        "prompts/list" if mode == HttpMode::LivePromptSignature => {
            let mut review = live_prompt("review");
            let mut prompts = vec![live_prompt("sibling")];
            if notified.load(Ordering::SeqCst) {
                // Dropping the duplicate would leave exactly the same
                // signature as the one reviewed before this notification.
                review["arguments"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name":"topic","required":true}));
                prompts.push(live_prompt("fresh"));
            }
            prompts.push(review);
            (rpc_result(&id, json!({"prompts":prompts})), None)
        }
        "prompts/list" if http_extras_mode(mode) => {
            (mock_prompts_list_response(&id, "extras", &rpc_params), None)
        }
        "prompts/get" if mode == HttpMode::PromptResponseShape => {
            let user = json!({"role":"user","content":"valid user"});
            let assistant =
                json!({"role":"assistant","content":{"type":"text","text":"valid assistant"}});
            let bad_role = json!({"role":"system","content":{"type":"text","text":"PRIVATE_ROLE"}});
            let bad_text = json!({"role":"user","content":{"type":"text","text":["PRIVATE_TEXT"]}});
            let messages = match rpc_params["arguments"]["topic"].as_str() {
                Some("role") => json!([bad_role]),
                Some("text") => json!([bad_text]),
                Some("mixed") => json!([user, bad_role, bad_text, assistant]),
                _ => json!([user,assistant,{"role":"user","content":{
                    "type":"image","mimeType":"image/png","data":"QUJDRA=="
                }}]),
            };
            (rpc_result(&id, json!({"messages":messages})), None)
        }
        "prompts/get" if http_extras_mode(mode) => {
            (mock_prompts_get_response(&id, &rpc_params, "remote"), None)
        }
        "resources/list" if mode == HttpMode::AlternateResources => (
            rpc_result(
                &id,
                json!({"resources": [
                    {"uri":"file:///notes.md","name":"shared"},
                    {"uri":"file:///missing","name":"stale"}
                ]}),
            ),
            None,
        ),
        "resources/list" if http_extras_mode(mode) => (
            mock_resources_list_response(&id, "extras", &rpc_params),
            None,
        ),
        "resources/templates/list" if http_extras_mode(mode) => {
            (mock_resource_templates_response(&id, "extras"), None)
        }
        "resources/read" if mode == HttpMode::ResourceResponseShape => (
            rpc_result(&id, json!({"contents":{"text":"PRIVATE_RESOURCE"}})),
            None,
        ),
        "resources/read" if http_extras_mode(mode) => (
            mock_resources_read_response(&id, "extras", &rpc_params),
            None,
        ),
        other => (
            rpc_error(&id, -32601, &format!("unknown method: {other}")),
            None,
        ),
    };
    if let HttpMode::Renewal(change) = mode {
        if initialize_count > 1 {
            if change == renewal::Change::RpcRejection && rpc_method == "tools/list" {
                response = rpc_error(&id, -32001, "PRIVATE_DIAGNOSTIC");
            } else {
                change.apply(&rpc_method, &mut response["result"]);
            }
        }
    }
    // T87: after any `tools/call`, the live HTTP mock serves the grown catalogs on the
    // follow-up list requests made by the notification refresh.
    if matches!(mode, HttpMode::LiveSse | HttpMode::LiveGet) && notified.load(Ordering::SeqCst) {
        if let Some(result) = response.get_mut("result") {
            match rpc_method.as_str() {
                "tools/list" => {
                    if let Some(tools) = result.get_mut("tools").and_then(Value::as_array_mut) {
                        tools.push(json!({
                            "name": "live_extra",
                            "description": "Tool added after tools/list_changed over HTTP SSE.",
                            "inputSchema": { "type": "object", "properties": {} },
                        }));
                    }
                }
                "prompts/list" => {
                    if let Some(prompts) = result.get_mut("prompts").and_then(Value::as_array_mut) {
                        prompts.push(json!({
                            "name": "live_summary",
                            "description": "Prompt added after prompts/list_changed over HTTP SSE",
                        }));
                    }
                }
                "resources/list" => {
                    if let Some(resources) =
                        result.get_mut("resources").and_then(Value::as_array_mut)
                    {
                        resources.push(json!({
                            "uri": "file:///live.txt",
                            "name": "live",
                            "mimeType": "text/plain",
                        }));
                    }
                }
                _ => {}
            }
        }
    }
    if mode == HttpMode::Sse
        && rpc_method == "tools/call"
        && rpc_params["arguments"]["text"] == "tc-progress"
    {
        let mut body = String::new();
        for frame in progress::samples(&rpc_params) {
            body.push_str(&format!("data: {frame}\n\n"));
        }
        body.push_str(&sse_body(&response));
        return write_split_http_response(
            &mut stream,
            200,
            "OK",
            &[("Content-Type", "text/event-stream")],
            body.as_bytes(),
        )
        .await;
    }
    if matches!(mode, HttpMode::LiveSse | HttpMode::LivePromptSignature)
        && rpc_method == "tools/call"
    {
        if mode == HttpMode::LivePromptSignature {
            // The client can start processing list_changed before the
            // rest of this SSE response has reached its socket.
            notified.store(true, Ordering::SeqCst);
        }
        let body = live_sse_body(&response);
        let headers = vec![
            ("Content-Type", "text/event-stream"),
            ("Cache-Control", "no-cache"),
        ];
        write_split_http_response(&mut stream, 200, "OK", &headers, body.as_bytes()).await?;
        notified.store(true, Ordering::SeqCst);
        return Ok(());
    }
    let framing = if mode == HttpMode::Sse {
        HttpMode::Sse
    } else {
        HttpMode::Json
    };
    write_rpc_response(&mut stream, framing, &response, session).await
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<Option<RecordedHttpRequest>> {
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
        if buffer.len() > 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP request headers too large",
            ));
        }
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if name == "content-length" {
                content_length = value.parse::<usize>().unwrap_or(0);
            }
            headers.push((name, value));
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
    let value: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    };
    Ok(Some(RecordedHttpRequest {
        method,
        path,
        headers,
        body: value,
    }))
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

/// Write an SSE response in two TCP writes so the client has to buffer partial events.
async fn write_split_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await?;
    let midpoint = body.len() / 2;
    stream.write_all(&body[..midpoint]).await?;
    stream.flush().await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    stream.write_all(&body[midpoint..]).await?;
    stream.flush().await
}

async fn write_empty(stream: &mut TcpStream, status: u16) -> std::io::Result<()> {
    let reason = match status {
        202 => "Accepted",
        204 => "No Content",
        _ => "OK",
    };
    write_http_response(stream, status, reason, &[], &[]).await
}

async fn write_text(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    message: &str,
) -> std::io::Result<()> {
    write_http_response(
        stream,
        status,
        reason,
        &[("Content-Type", "text/plain")],
        message.as_bytes(),
    )
    .await
}

fn sse_body(response: &Value) -> String {
    let json = serde_json::to_string(response).expect("serialize mock SSE response");
    let split = json.find("\"id\"").unwrap_or(json.len());
    let (first, second) = json.split_at(split);
    let mut body = String::new();
    // A comment, then a server notification, then the response split over two `data:` lines.
    body.push_str(": keep-alive comment\n\n");
    body.push_str("event: message\n");
    body.push_str(
        "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\",\"params\":{\"level\":\"info\",\"data\":\"working\"}}\n\n",
    );
    body.push_str("event: message\n");
    body.push_str(&format!("data: {first}\n"));
    body.push_str(&format!("data: {second}\n\n"));
    body
}

/// T87: an SSE body that pushes the three catalog `list_changed` notifications before the
/// JSON-RPC response. The client must apply them (refetching tools/prompts/resources) without
/// losing the `tools/call` response that follows in the same stream.
fn live_sse_body(response: &Value) -> String {
    let mut body = String::new();
    for method in [
        "notifications/tools/list_changed",
        "notifications/prompts/list_changed",
        "notifications/resources/list_changed",
    ] {
        let note = json!({ "jsonrpc": "2.0", "method": method });
        body.push_str("event: message\n");
        body.push_str(&format!("data: {note}\n\n"));
    }
    let json = serde_json::to_string(response).unwrap_or_default();
    body.push_str("event: message\n");
    body.push_str(&format!("data: {json}\n\n"));
    body
}

async fn write_rpc_response(
    stream: &mut TcpStream,
    framing: HttpMode,
    response: &Value,
    session: Option<&str>,
) -> std::io::Result<()> {
    if framing == HttpMode::Sse {
        let body = sse_body(response);
        let mut headers = vec![
            ("Content-Type", "text/event-stream"),
            ("Cache-Control", "no-cache"),
        ];
        if let Some(session) = session {
            headers.push(("Mcp-Session-Id", session));
        }
        write_split_http_response(stream, 200, "OK", &headers, body.as_bytes()).await
    } else {
        let body = serde_json::to_vec(response)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let mut headers = vec![("Content-Type", "application/json")];
        if let Some(session) = session {
            headers.push(("Mcp-Session-Id", session));
        }
        write_http_response(stream, 200, "OK", &headers, &body).await
    }
}

// ---------------------------------------------------------------------------
// ToolContext test collaborators
// ---------------------------------------------------------------------------

/// Permission requester that records every request and returns a mutable decision.
struct RecordingPermissionRequester {
    decision: Mutex<PermissionDecision>,
    requests: Mutex<Vec<PermissionRequest>>,
}

impl RecordingPermissionRequester {
    fn new(decision: PermissionDecision) -> Self {
        Self {
            decision: Mutex::new(decision),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn set_decision(&self, decision: PermissionDecision) {
        *self.decision.lock().unwrap_or_else(PoisonError::into_inner) = decision;
    }

    fn recorded(&self) -> Vec<PermissionRequest> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl PermissionRequester for RecordingPermissionRequester {
    async fn request(
        &self,
        request: PermissionRequest,
    ) -> Result<PermissionDecision, PermissionError> {
        let decision = *self.decision.lock().unwrap_or_else(PoisonError::into_inner);
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        Ok(decision)
    }
}

struct NoopFileTracker;

impl FileTracker for NoopFileTracker {
    fn record(&self, _path: &Path, _hash: &str) {}

    fn get(&self, _path: &Path) -> Option<FileRecord> {
        None
    }

    fn invalidate(&self, _path: &Path) {}

    fn clear(&self) {}
}

struct NoopSnapshotManager;

#[async_trait]
impl SnapshotManager for NoopSnapshotManager {
    async fn snapshot(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        paths: &[std::path::PathBuf],
    ) -> Result<SnapshotRecord, SnapshotError> {
        Ok(SnapshotRecord {
            id: Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid: String::new(),
            files: paths
                .iter()
                .map(|path| opencode_core::normalize_path(path))
                .collect(),
            created_at: opencode_core::now_millis(),
        })
    }

    async fn restore(&self, _snapshot_id: Uuid) -> Result<(), SnapshotError> {
        Ok(())
    }

    async fn latest(&self, _session_id: Uuid) -> Result<Option<SnapshotRecord>, SnapshotError> {
        Ok(None)
    }
}

fn tool_context(
    temp: &TempDir,
    requester: Arc<dyn PermissionRequester>,
    cancel: CancellationToken,
) -> ToolContext {
    let workspace = temp.path().to_path_buf();
    ToolContext {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
        call_id: "mcp-test-call".to_owned(),
        workspace_root: workspace.clone(),
        working_dir: workspace,
        agent_mode: AgentMode::Build,
        cancel,
        file_tracker: Arc::new(NoopFileTracker),
        snapshots: Arc::new(NoopSnapshotManager),
        lsp_client: None,
        permission_requester: requester,
        events: EventBus::default(),
    }
}

fn allowing_context(temp: &TempDir) -> (ToolContext, Arc<RecordingPermissionRequester>) {
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Allow));
    let context = tool_context(temp, requester.clone(), CancellationToken::new());
    (context, requester)
}

fn permission_rule(
    action: PermissionAction,
    pattern: &str,
    effect: PermissionEffect,
) -> PermissionRule {
    PermissionRule {
        action,
        pattern: pattern.to_owned(),
        effect,
        scope: PermissionScope::Global,
    }
}

fn find_tool(tools: &[Arc<dyn Tool>], name: &str) -> Arc<dyn Tool> {
    tools
        .iter()
        .find(|tool| tool.name() == name)
        .unwrap_or_else(|| panic!("tool `{name}` was not registered"))
        .clone()
}

fn tool_names(tools: &[Arc<dyn Tool>]) -> BTreeSet<String> {
    tools.iter().map(|tool| tool.name().to_owned()).collect()
}

fn expected_names(namespace: &str) -> BTreeSet<String> {
    [
        "echo",
        "fail",
        "mixed",
        "whereami",
        "rpc_error",
        "slow",
        "Upper-Case_Tool",
    ]
    .into_iter()
    .map(|tool| format!("{namespace}_{tool}"))
    .collect()
}

async fn connected_manager(
    config: McpServerConfig,
    timeout: Duration,
) -> (McpManager, opencode_integrations::mcp::McpServerInfo) {
    let manager = McpManager::with_timeout(timeout);
    let outcomes = manager.connect_all(std::slice::from_ref(&config)).await;
    assert_eq!(outcomes.len(), 1, "expected exactly one outcome");
    match outcomes.into_iter().next() {
        Some(McpServerOutcome::Connected(info)) => (manager, info),
        other => panic!("expected a connected server, got {other:?}"),
    }
}

async fn start_lifeline() -> (TcpListener, String) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind lifeline listener");
    let addr = listener.local_addr().expect("lifeline address");
    (listener, addr.to_string())
}

async fn accept_lifeline(listener: TcpListener) -> TcpStream {
    let (socket, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept())
        .await
        .expect("mock server did not connect its lifeline")
        .expect("accept lifeline");
    socket
}

async fn assert_lifeline_closed(mut socket: TcpStream) {
    let mut buffer = [0u8; 16];
    let outcome = tokio::time::timeout(Duration::from_secs(3), socket.read(&mut buffer))
        .await
        .expect("lifeline did not close after the server was shut down");
    match outcome {
        Ok(0) => {}
        Ok(read) => panic!("unexpected bytes on lifeline: {read}"),
        // A connection reset also proves the child process is gone.
        Err(_) => {}
    }
}

// ---------------------------------------------------------------------------
// Deterministic offline tests
// ---------------------------------------------------------------------------

#[test]
fn default_startup_timeout_is_ten_seconds() {
    assert_eq!(DEFAULT_STARTUP_TIMEOUT, Duration::from_secs(10));
    assert_eq!(McpManager::new().startup_timeout(), Duration::from_secs(10));
    assert_eq!(
        McpManager::default().startup_timeout(),
        Duration::from_secs(10)
    );
    assert_eq!(
        McpManager::with_timeout(Duration::from_millis(25)).startup_timeout(),
        Duration::from_millis(25)
    );
}

#[test]
fn mcp_server_config_serde_contract_is_compatible() {
    let stdio: McpServerConfig = serde_json::from_value(json!({
        "name": "fs",
        "transport": "stdio",
        "command": "mcp-fs",
        "args": ["--root", "."],
        "env": { "TOKEN": "value" },
        "cwd": "/tmp",
    }))
    .expect("stdio config should deserialize");
    assert_eq!(stdio.transport, McpTransport::Stdio);
    assert!(stdio.enabled);
    assert_eq!(stdio.command.as_deref(), Some("mcp-fs"));
    assert_eq!(stdio.args, ["--root", "."]);
    assert_eq!(stdio.env.get("TOKEN").map(String::as_str), Some("value"));
    assert_eq!(stdio.cwd.as_deref(), Some("/tmp"));

    let http: McpServerConfig = serde_json::from_value(json!({
        "name": "web",
        "transport": "http",
        "url": "http://127.0.0.1:9000/mcp",
        "headers": { "Authorization": "Bearer x" },
    }))
    .expect("http alias should deserialize");
    assert_eq!(http.transport, McpTransport::StreamableHttp);
    assert!(http.enabled);
    assert_eq!(http.url.as_deref(), Some("http://127.0.0.1:9000/mcp"));
    assert_eq!(
        http.headers.get("Authorization").map(String::as_str),
        Some("Bearer x")
    );

    let streamable: McpServerConfig = serde_json::from_value(json!({
        "transport": "streamable_http",
        "url": "http://127.0.0.1:9000/mcp",
        "enabled": false,
    }))
    .expect("streamable_http transport should deserialize");
    assert_eq!(streamable.transport, McpTransport::StreamableHttp);
    assert!(!streamable.enabled);
    assert_eq!(streamable.name, "");

    assert_eq!(
        serde_json::to_value(&stdio).expect("serialize stdio config")["transport"],
        json!("stdio")
    );
    assert_eq!(
        serde_json::to_value(&http).expect("serialize http config")["transport"],
        json!("streamable_http")
    );

    let constructed = McpServerConfig::stdio("local", "mcp-local");
    assert_eq!(constructed.transport, McpTransport::Stdio);
    assert_eq!(constructed.command.as_deref(), Some("mcp-local"));
    assert!(constructed.enabled);
    let constructed_http = McpServerConfig::streamable_http("remote", "http://127.0.0.1/mcp");
    assert_eq!(constructed_http.transport, McpTransport::StreamableHttp);
    assert_eq!(
        constructed_http.url.as_deref(),
        Some("http://127.0.0.1/mcp")
    );
    assert!(constructed_http.enabled);
}

#[test]
fn naming_helpers_sanitize_and_namespace() {
    // OpenCode's rule: preserve case and hyphens, replace everything outside
    // `[A-Za-z0-9_-]` with `_`, and turn dots in server names into `_`.
    assert_eq!(sanitize_server_name("My-Server.v2"), "My-Server_v2");
    assert_eq!(sanitize_server_name("  Mixed CASE  "), "__Mixed_CASE__");
    assert_eq!(sanitize_server_name("already_ok_1"), "already_ok_1");
    assert_eq!(sanitize_server_name("qastdio.local"), "qastdio_local");
    assert_eq!(sanitize_server_name(""), "server");
    assert_eq!(sanitize_tool_name("Upper-Case.Tool"), "Upper-Case_Tool");
    assert_eq!(sanitize_tool_name("get-Token"), "get-Token");
    assert_eq!(sanitize_tool_name("dir/list"), "dir_list");
    assert_eq!(sanitize_tool_name(""), "tool");
    assert_eq!(sanitize_tool_name("..."), "___");
    assert_eq!(
        namespaced_tool_name("My-Server", "Upper-Case.Tool"),
        "My-Server_Upper-Case_Tool"
    );
    assert_eq!(
        namespaced_tool_name("qastdio.local", "get-Token"),
        "qastdio_local_get-Token"
    );
}

#[tokio::test]
async fn stdio_connect_lists_tools_and_calls_them() {
    let temp = TempDir::new().expect("temp dir");
    let mut config = stdio_config("Mock Stdio", "normal", Some(temp.path()));
    config
        .env
        .insert(MOCK_ECHO_ENV.to_owned(), "env-value".to_owned());
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    assert_eq!(info.name, "Mock Stdio");
    assert_eq!(info.namespace, "Mock_Stdio");
    assert_eq!(info.transport, McpTransport::Stdio);
    assert_eq!(info.tool_count, 7);
    assert_eq!(manager.servers(), vec![info.clone()]);

    let tools = manager.tools();
    assert_eq!(tool_names(&tools), expected_names("Mock_Stdio"));
    for tool in &tools {
        let definition = tool.definition();
        assert_eq!(definition.name, tool.name());
        assert!(
            !definition.description.is_empty(),
            "tool `{}` has no description",
            tool.name()
        );
        assert!(definition.parameters.is_object());
        assert_eq!(tool.permission_action(), Some(PermissionAction::Mcp));
        assert!(!tool.is_read_only());
        assert!(tool.affected_paths(&json!({})).is_empty());
    }
    let echo_definition = find_tool(&tools, "Mock_Stdio_echo").definition();
    assert_eq!(echo_definition.description, "Echo text back.");
    assert_eq!(
        echo_definition.parameters["properties"]["text"]["type"],
        json!("string")
    );
    assert_eq!(echo_definition.parameters["required"], json!(["text"]));

    let (ctx, requester) = allowing_context(&temp);
    let echo = find_tool(&tools, "Mock_Stdio_echo");
    let output = echo
        .execute(json!({ "text": "hello mcp" }), &ctx)
        .await
        .expect("echo should succeed");
    assert_eq!(output.content, "echo[Mock Stdio]: hello mcp");
    assert_eq!(output.diff, None);
    assert_eq!(output.metadata, Value::Null);
    assert!(!output.truncated);

    let requests = requester.recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Mcp);
    assert_eq!(requests[0].target, "Mock_Stdio_echo");
    assert_eq!(requests[0].description.as_deref(),
        Some("Call “echo” on “Mock Stdio” through a local process.\nSends 1 text value. Values are hidden."));
    assert_eq!(requests[0].session_id, ctx.session_id);

    // The original MCP name (with punctuation) is used for `tools/call`.
    let upper = find_tool(&tools, "Mock_Stdio_Upper-Case_Tool");
    let output = upper
        .execute(json!({ "value": "abc" }), &ctx)
        .await
        .expect("sanitized tool should succeed");
    assert_eq!(output.content, "called Upper-Case.Tool with abc");

    // Text items are concatenated; image/resource items are summarized.
    let mixed = find_tool(&tools, "Mock_Stdio_mixed");
    let output = mixed
        .execute(json!({}), &ctx)
        .await
        .expect("mixed content should succeed");
    assert_eq!(output.content, EXPECTED_MIXED);

    // `isError: true` becomes a typed tool error carrying the server text.
    let fail = find_tool(&tools, "Mock_Stdio_fail");
    let error = fail
        .execute(json!({}), &ctx)
        .await
        .expect_err("isError result must be an error");
    assert_eq!(error, ToolError::Other("boom from Mock Stdio".to_owned()));

    // JSON-RPC errors become typed tool errors carrying the code and message.
    let rpc_error_tool = find_tool(&tools, "Mock_Stdio_rpc_error");
    let error = rpc_error_tool
        .execute(json!({}), &ctx)
        .await
        .expect_err("JSON-RPC error must be an error");
    match error {
        ToolError::Other(message) => {
            assert!(message.contains("-32000"), "missing code: {message}");
            assert!(
                message.contains("kaboom from Mock Stdio"),
                "missing message: {message}"
            );
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }

    // Env extends the inherited environment and cwd is honored.
    let whereami = find_tool(&tools, "Mock_Stdio_whereami");
    let output = whereami
        .execute(json!({}), &ctx)
        .await
        .expect("whereami should succeed");
    let mut lines = output.content.lines();
    let reported_cwd = lines
        .next()
        .and_then(|line| line.strip_prefix("cwd="))
        .expect("cwd line");
    assert_eq!(
        Path::new(reported_cwd)
            .canonicalize()
            .expect("canonical reported cwd"),
        temp.path().canonicalize().expect("canonical temp cwd")
    );
    assert_eq!(lines.next(), Some("env=env-value"));

    manager.shutdown().await;
    assert!(manager.tools().is_empty());
    assert!(manager.servers().is_empty());
    // A tool handle kept across shutdown fails promptly instead of hanging.
    let after_shutdown = tokio::time::timeout(
        Duration::from_secs(2),
        echo.execute(json!({ "text": "late" }), &ctx),
    )
    .await
    .expect("call after shutdown must not hang")
    .expect_err("call after shutdown must fail");
    match after_shutdown {
        ToolError::Other(message) => assert!(
            message.contains("closed"),
            "unexpected shutdown error: {message}"
        ),
        other => panic!("expected ToolError::Other, got {other:?}"),
    }
    // Shutdown is idempotent.
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_drains_stderr_so_child_does_not_block() {
    // The mock writes ~460 KiB to stderr before reading stdin; without draining, connect would
    // block on the full pipe until the startup timeout.
    let config = stdio_config("Noisy", "stderr_flood", None);
    let started = Instant::now();
    let (manager, info) = connected_manager(config, Duration::from_secs(5)).await;
    assert_eq!(info.namespace, "Noisy");
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "stderr flood delayed startup: {:?}",
        started.elapsed()
    );

    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "Noisy_echo");
    let output = echo
        .execute(json!({ "text": "still responsive" }), &ctx)
        .await
        .expect("echo should work after stderr flood");
    assert_eq!(output.content, "echo[Noisy]: still responsive");
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_startup_timeout_skips_slow_servers_without_blocking() {
    // Prime the exact child executable and transport before measuring the
    // five concurrent starts. Windows may scan a freshly linked test binary
    // on first use. Keep both the startup deadline and the elapsed bound.
    #[cfg(windows)]
    {
        let (warm, info) =
            connected_manager(stdio_config("Fast", "normal", None), SMALL_TIMEOUT).await;
        assert_eq!(info.tool_count, 7);
        warm.shutdown().await;
    }
    let timeout = Duration::from_millis(500);
    let manager = McpManager::with_timeout(timeout);
    let slow_names = ["slow-a", "slow-b", "slow-c", "slow-d"];
    let mut configs = slow_names
        .iter()
        .map(|name| stdio_config(name, "slow_init", None))
        .collect::<Vec<_>>();
    configs.push(stdio_config("Fast", "normal", None));

    let started = Instant::now();
    let outcomes = manager.connect_all(&configs).await;
    let elapsed = started.elapsed();

    assert_eq!(outcomes.len(), 5);
    for (index, expected_name) in slow_names.iter().enumerate() {
        match &outcomes[index] {
            McpServerOutcome::Failed { name, error } => {
                assert_eq!(name, expected_name);
                assert!(
                    error.contains("did not finish startup"),
                    "missing timeout detail: {error}"
                );
                assert!(error.contains("500ms"), "missing timeout value: {error}");
            }
            other => panic!("expected timeout failure for {expected_name}, got {other:?}"),
        }
    }
    match &outcomes[4] {
        McpServerOutcome::Connected(info) => {
            assert_eq!(info.name, "Fast");
            assert_eq!(info.namespace, "Fast");
            assert_eq!(info.tool_count, 7);
        }
        other => panic!("expected the fast server to connect, got {other:?}"),
    }
    // Sequential handling would take 4 * (500ms timeout + teardown); concurrent handling is
    // bounded by roughly one timeout plus teardown.
    assert!(
        elapsed < Duration::from_millis(1600),
        "slow servers blocked each other: elapsed {elapsed:?}"
    );

    let names = tool_names(&manager.tools());
    assert!(names.contains("Fast_echo"));
    assert!(!names.iter().any(|name| name.starts_with("slow")));
    assert_eq!(manager.servers().len(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_missing_command_broken_configs_and_crashes_are_skipped() {
    let temp = TempDir::new().expect("temp dir");
    let mut missing = McpServerConfig::stdio(
        "missing",
        temp.path()
            .join("definitely-not-an-mcp-binary")
            .display()
            .to_string(),
    );
    missing.args = vec!["--help".to_owned()];

    let crash = stdio_config("crash", "crash", None);

    let mut no_url = McpServerConfig::streamable_http("no-url", "http://127.0.0.1:1/mcp");
    no_url.url = None;

    let mut disabled = stdio_config("disabled", "normal", None);
    disabled.enabled = false;
    disabled.command = Some(
        temp.path()
            .join("disabled-must-not-spawn")
            .display()
            .to_string(),
    );

    let ok = stdio_config("Ok", "normal", None);

    let manager = McpManager::with_timeout(Duration::from_secs(5));
    let started = Instant::now();
    let outcomes = manager
        .connect_all(&[missing, crash, no_url, disabled, ok])
        .await;
    let elapsed = started.elapsed();

    assert_eq!(outcomes.len(), 5);
    match &outcomes[0] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "missing");
            assert!(
                error.contains("failed to start MCP server"),
                "missing spawn detail: {error}"
            );
        }
        other => panic!("expected missing command failure, got {other:?}"),
    }
    match &outcomes[1] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "crash");
            assert!(
                error.contains("closed the connection"),
                "missing crash detail: {error}"
            );
        }
        other => panic!("expected crash failure, got {other:?}"),
    }
    match &outcomes[2] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "no-url");
            assert!(
                error.contains("non-empty `url`"),
                "missing config detail: {error}"
            );
        }
        other => panic!("expected invalid config failure, got {other:?}"),
    }
    assert_eq!(
        outcomes[3],
        McpServerOutcome::Disabled {
            name: "disabled".to_owned()
        }
    );
    assert!(!outcomes[3].is_connected());
    assert_eq!(outcomes[3].name(), "disabled");
    assert!(outcomes[4].is_connected());
    assert_eq!(outcomes[4].name(), "Ok");
    assert!(
        elapsed < Duration::from_secs(3),
        "fast failures should not wait for the startup timeout: {elapsed:?}"
    );

    let names = tool_names(&manager.tools());
    assert_eq!(names, expected_names("Ok"));

    // Calling `connect` directly on a disabled config reports `Disabled` and spawns nothing.
    let mut direct_disabled = stdio_config("direct", "normal", None);
    direct_disabled.enabled = false;
    let error = manager
        .connect(&direct_disabled)
        .await
        .expect_err("disabled config must not connect");
    assert_eq!(
        error,
        McpError::Disabled {
            server: "direct".to_owned()
        }
    );
    assert_eq!(manager.servers().len(), 1);
    manager.shutdown().await;
}

#[tokio::test]
async fn invalid_server_configs_are_reported() {
    let manager = McpManager::with_timeout(Duration::from_millis(200));

    let mut no_command = McpServerConfig::stdio("no-command", "placeholder");
    no_command.command = None;
    let error = manager
        .connect(&no_command)
        .await
        .expect_err("stdio without command must fail");
    match error {
        McpError::InvalidConfig { server, message } => {
            assert_eq!(server, "no-command");
            assert!(
                message.contains("`command`"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected InvalidConfig, got {other:?}"),
    }

    let bad_scheme = McpServerConfig::streamable_http("bad-scheme", "ftp://127.0.0.1/mcp");
    let error = manager
        .connect(&bad_scheme)
        .await
        .expect_err("non-http URL must fail");
    assert!(matches!(error, McpError::InvalidConfig { .. }));

    let mut bad_header = McpServerConfig::streamable_http("bad-header", "http://127.0.0.1:1/mcp");
    bad_header
        .headers
        .insert("Bad Header".to_owned(), "value".to_owned());
    let error = manager
        .connect(&bad_header)
        .await
        .expect_err("invalid header name must fail");
    match error {
        McpError::InvalidConfig { message, .. } => {
            assert!(
                message.contains("Bad Header"),
                "unexpected message: {message}"
            );
            // Header values may carry credentials and must never be echoed.
            assert!(!message.contains("value"), "header value leaked: {message}");
        }
        other => panic!("expected InvalidConfig, got {other:?}"),
    }
}

#[tokio::test]
async fn stdio_connect_namespaces_avoid_collisions() {
    let configs = vec![
        stdio_config("My-Server", "normal", None),
        stdio_config("My.Server", "normal", None),
        stdio_config("My/Server", "normal", None),
        stdio_config("Other Tools", "normal", None),
    ];
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&configs).await;
    let namespaces = outcomes
        .iter()
        .map(|outcome| match outcome {
            McpServerOutcome::Connected(info) => info.namespace.as_str(),
            other => panic!("expected connected server, got {other:?}"),
        })
        .collect::<Vec<_>>();
    // Case and hyphens are preserved; `.` and `/` both normalize to `_`, so the
    // second and third servers collide and the later one gets the `_2` suffix.
    assert_eq!(
        namespaces,
        vec!["My-Server", "My_Server", "My_Server_2", "Other_Tools"]
    );

    let names = tool_names(&manager.tools());
    assert!(names.contains("My-Server_echo"));
    assert!(names.contains("My_Server_echo"));
    assert!(names.contains("My_Server_2_echo"));
    assert!(names.contains("Other_Tools_echo"));
    assert!(names.contains("My-Server_Upper-Case_Tool"));
    assert!(names.contains("My_Server_2_Upper-Case_Tool"));
    // The pure helper cannot know about collisions; the manager resolves them.
    assert_eq!(namespaced_tool_name("My-Server", "echo"), "My-Server_echo");
    assert_eq!(namespaced_tool_name("My.Server", "echo"), "My_Server_echo");
    assert_eq!(namespaced_tool_name("My/Server", "echo"), "My_Server_echo");

    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let tools = manager.tools();
    let first = find_tool(&tools, "My-Server_echo");
    let second = find_tool(&tools, "My_Server_echo");
    let third = find_tool(&tools, "My_Server_2_echo");
    let fourth = find_tool(&tools, "Other_Tools_echo");
    assert_eq!(
        first
            .execute(json!({ "text": "one" }), &ctx)
            .await
            .expect("first server echo")
            .content,
        "echo[My-Server]: one"
    );
    assert_eq!(
        second
            .execute(json!({ "text": "two" }), &ctx)
            .await
            .expect("second server echo")
            .content,
        "echo[My.Server]: two"
    );
    assert_eq!(
        third
            .execute(json!({ "text": "three" }), &ctx)
            .await
            .expect("third server echo")
            .content,
        "echo[My/Server]: three"
    );
    assert_eq!(
        fourth
            .execute(json!({ "text": "four" }), &ctx)
            .await
            .expect("fourth server echo")
            .content,
        "echo[Other Tools]: four"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_duplicate_sanitized_tool_names_get_collision_suffixes() {
    let config = stdio_config("dupe", "dupe", None);
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 11);
    let tools = manager.tools();
    let names = tool_names(&tools);
    assert_eq!(names.len(), 11);
    // `Dup.Tool` and `Dup/Tool` both normalize to `Dup_Tool`: the first keeps
    // the base name and the later collision is suffixed with `_2`. Case and
    // hyphens are preserved, so `Dup-Tool` and `dup_tool` stay distinct.
    assert_eq!(
        names
            .iter()
            .filter(|name| *name == "dupe_Dup_Tool" || *name == "dupe_Dup_Tool_2")
            .count(),
        2
    );
    assert!(names.contains("dupe_Dup-Tool"));
    assert!(names.contains("dupe_dup_tool"));

    // Each colliding tool is still callable with its original MCP name.
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let first = find_tool(&tools, "dupe_Dup_Tool");
    let output = first
        .execute(json!({}), &ctx)
        .await
        .expect("first colliding tool should be callable");
    assert_eq!(output.content, "dup first from dupe");
    let second = find_tool(&tools, "dupe_Dup_Tool_2");
    let output = second
        .execute(json!({}), &ctx)
        .await
        .expect("second colliding tool should be callable");
    assert_eq!(output.content, "dup second from dupe");
    let hyphen = find_tool(&tools, "dupe_Dup-Tool");
    assert_eq!(
        hyphen
            .execute(json!({}), &ctx)
            .await
            .expect("hyphenated tool")
            .content,
        "dup hyphen from dupe"
    );
    let lower = find_tool(&tools, "dupe_dup_tool");
    assert_eq!(
        lower
            .execute(json!({}), &ctx)
            .await
            .expect("lowercase tool")
            .content,
        "dup lower from dupe"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_paginated_tools_list_is_followed() {
    let config = stdio_config("paged", "paged", None);
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 4);
    assert_eq!(
        tool_names(&manager.tools()),
        [
            "paged_echo",
            "paged_fail",
            "paged_mixed",
            "paged_Upper-Case_Tool"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
    );
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "paged_echo");
    assert_eq!(
        echo.execute(json!({ "text": "pages" }), &ctx)
            .await
            .expect("paged tool call")
            .content,
        "echo[paged]: pages"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_argument_validation_and_permission_denial() {
    let config = stdio_config("Guard", "normal", None);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let temp = TempDir::new().expect("temp dir");
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
    let ctx = tool_context(&temp, requester.clone(), CancellationToken::new());
    let echo = find_tool(&manager.tools(), "Guard_echo");

    // Invalid argument shapes fail before a permission request or a server call.
    let error = echo
        .execute(json!("not an object"), &ctx)
        .await
        .expect_err("non-object arguments must be rejected");
    match error {
        ToolError::InvalidArguments(message) => {
            assert!(
                message.starts_with("Invalid arguments:"),
                "unexpected invalid-arguments text: {message}"
            );
        }
        other => panic!("expected InvalidArguments, got {other:?}"),
    }
    assert!(requester.recorded().is_empty());

    // A denied permission request prevents the call.
    let error = echo
        .execute(json!({ "text": "denied" }), &ctx)
        .await
        .expect_err("denied permission must reject the call");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Mcp,
            target: "Guard_echo".to_owned(),
        }
    );
    let requests = requester.recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Mcp);
    assert_eq!(requests[0].target, "Guard_echo");
    assert_eq!(requests[0].session_id, ctx.session_id);

    // Once allowed, the same tool works.
    requester.set_decision(PermissionDecision::Allow);
    let output = echo
        .execute(json!({ "text": "allowed" }), &ctx)
        .await
        .expect("allowed call should succeed");
    assert_eq!(output.content, "echo[Guard]: allowed");
    assert_eq!(requester.recorded().len(), 2);
    manager.shutdown().await;
}

#[tokio::test]
async fn mcp_tool_permissions_use_the_mcp_action_and_glob_pattern_rules() {
    let config = stdio_config("qastdio", "normal", None);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let temp = TempDir::new().expect("temp dir");
    let tools = manager.tools();

    // `[permissions.mcp]` style patterns: allow one tool, deny another, and
    // leave everything else at the Ask fallback.
    let rules = vec![
        permission_rule(
            PermissionAction::Mcp,
            "qastdio_echo",
            PermissionEffect::Allow,
        ),
        permission_rule(
            PermissionAction::Mcp,
            "qastdio_fail",
            PermissionEffect::Deny,
        ),
        permission_rule(
            PermissionAction::Mcp,
            "qastdio_Upper-Case_*",
            PermissionEffect::Allow,
        ),
    ];
    let engine = Arc::new(
        PermissionEngine::new(EventBus::new(16), rules, PermissionMode::NonInteractive)
            .expect("permission engine"),
    );
    let ctx = tool_context(&temp, engine.clone(), CancellationToken::new());

    let echo = find_tool(&tools, "qastdio_echo");
    assert_eq!(
        echo.permission_action(),
        Some(PermissionAction::Mcp),
        "MCP tools use the dedicated mcp action, not shell"
    );
    assert_eq!(
        echo.execute(json!({ "text": "allowed" }), &ctx)
            .await
            .expect("pattern-allowed MCP tool")
            .content,
        "echo[qastdio]: allowed"
    );
    let upper = find_tool(&tools, "qastdio_Upper-Case_Tool");
    assert_eq!(
        upper
            .execute(json!({ "value": "pattern" }), &ctx)
            .await
            .expect("prefix pattern allows the preserved-case tool")
            .content,
        "called Upper-Case.Tool with pattern"
    );
    let fail = find_tool(&tools, "qastdio_fail");
    assert_eq!(
        fail.execute(json!({}), &ctx)
            .await
            .expect_err("deny pattern blocks the MCP tool before tools/call"),
        ToolError::PermissionDenied {
            action: PermissionAction::Mcp,
            target: "qastdio_fail".to_owned(),
        }
    );
    // No matching rule => Ask; non-interactive Ask is denied without a prompt.
    let mixed = find_tool(&tools, "qastdio_mixed");
    assert_eq!(
        mixed
            .execute(json!({}), &ctx)
            .await
            .expect_err("unmatched MCP tool asks then denies"),
        ToolError::PermissionDenied {
            action: PermissionAction::Mcp,
            target: "qastdio_mixed".to_owned(),
        }
    );

    // `shell = allow` alone must not auto-run MCP tools.
    let shell_only = Arc::new(
        PermissionEngine::new(
            EventBus::new(16),
            vec![permission_rule(
                PermissionAction::Shell,
                "*",
                PermissionEffect::Allow,
            )],
            PermissionMode::NonInteractive,
        )
        .expect("shell-only engine"),
    );
    assert_eq!(
        shell_only.evaluate(PermissionAction::Mcp, "qastdio_echo"),
        PermissionEffect::Ask,
        "shell rules must not grant MCP access"
    );
    assert_eq!(
        shell_only.evaluate(PermissionAction::Shell, "echo hi"),
        PermissionEffect::Allow
    );
    let ctx = tool_context(&temp, shell_only, CancellationToken::new());
    assert_eq!(
        echo.execute(json!({ "text": "shell-only" }), &ctx)
            .await
            .expect_err("shell allow must not authorize an MCP tool"),
        ToolError::PermissionDenied {
            action: PermissionAction::Mcp,
            target: "qastdio_echo".to_owned(),
        }
    );

    // Catch-all + per-tool overrides follow the engine's last-match-wins,
    // global-deny-absolute rules (the config loader sorts pattern specificity).
    let patterned = PermissionEngine::new(
        EventBus::new(16),
        vec![
            permission_rule(PermissionAction::Mcp, "*", PermissionEffect::Allow),
            permission_rule(PermissionAction::Mcp, "qastdio_echo", PermissionEffect::Ask),
            permission_rule(
                PermissionAction::Mcp,
                "qastdio_fail",
                PermissionEffect::Deny,
            ),
        ],
        PermissionMode::NonInteractive,
    )
    .expect("patterned engine");
    assert_eq!(
        patterned.evaluate(PermissionAction::Mcp, "qastdio_echo"),
        PermissionEffect::Ask
    );
    assert_eq!(
        patterned.evaluate(PermissionAction::Mcp, "qastdio_mixed"),
        PermissionEffect::Allow
    );
    assert_eq!(
        patterned.evaluate(PermissionAction::Mcp, "qastdio_fail"),
        PermissionEffect::Deny
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn stdio_cancellation_and_shutdown_kill_child_processes() {
    let (listener, lifeline_addr) = start_lifeline().await;
    let mut config = stdio_config("Slowpoke", "normal", None);
    config
        .env
        .insert(MOCK_LIFELINE_ENV.to_owned(), lifeline_addr);
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let tools = manager.tools();

    // The child holds its lifeline open while it is alive.
    let mut lifeline = accept_lifeline(listener).await;
    let mut probe = [0u8; 8];
    assert!(
        tokio::time::timeout(Duration::from_millis(100), lifeline.read(&mut probe))
            .await
            .is_err(),
        "lifeline closed while the child should still be running"
    );

    // Cancelling the ToolContext aborts an in-flight tools/call promptly.
    let temp = TempDir::new().expect("temp dir");
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Allow));
    let cancel = CancellationToken::new();
    let ctx = tool_context(&temp, requester, cancel.clone());
    let cancel_task = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            cancel.cancel();
        })
    };
    let slow = find_tool(&tools, "Slowpoke_slow");
    let started = Instant::now();
    let error = slow
        .execute(json!({ "ms": 5000 }), &ctx)
        .await
        .expect_err("cancelled call must fail");
    assert_eq!(error, ToolError::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation took too long: {:?}",
        started.elapsed()
    );
    let _ = cancel_task.await;

    // Shutdown terminates the child (which is still sleeping inside `tools/call`).
    let started = Instant::now();
    manager.shutdown().await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown took too long: {:?}",
        started.elapsed()
    );
    assert_lifeline_closed(lifeline).await;
    assert!(manager.tools().is_empty());
    manager.shutdown().await;
}

#[tokio::test]
async fn tool_completion_status_malformed_result_cannot_be_returned_or_replayed() {
    let mock = HttpMock::start(HttpMode::MalformedToolStatus).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&mock.config("demo")).await.unwrap();
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "demo_echo");
    let failure = echo
        .execute(json!({"text":"malformed"}), &ctx)
        .await
        .unwrap_err();
    let ToolError::Other(message) = failure else {
        panic!("Expected a protocol error")
    };
    assert_eq!(
        message,
        "MCP protocol error: tools/call returned a non-boolean isError flag."
    );
    // A malformed reply is terminal for this request. The user can still
    // choose to issue another call on the same connection.
    let next = echo.execute(json!({"text":"again"}), &ctx).await.unwrap();
    assert_eq!(next.content, "echo[http]: again");
    let requests = mock.recorded();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.rpc_method() == Some("initialize"))
            .count(),
        1
    );
    let calls = requests
        .iter()
        .filter(|r| r.rpc_method() == Some("tools/call"))
        .map(|r| r.body["params"]["arguments"]["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(calls, ["malformed", "again"]);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_json_transport_connect_call_and_session_headers() {
    let mock = HttpMock::start(HttpMode::Json).await;
    let temp = TempDir::new().expect("temp dir");
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("Remote HTTP")]).await;
    let info = match outcomes.into_iter().next() {
        Some(McpServerOutcome::Connected(info)) => info,
        other => panic!("expected connected HTTP server, got {other:?}"),
    };
    assert_eq!(info.name, "Remote HTTP");
    assert_eq!(info.namespace, "Remote_HTTP");
    assert_eq!(info.transport, McpTransport::StreamableHttp);
    assert_eq!(info.tool_count, http_tools().len());

    let tools = manager.tools();
    let names = tool_names(&tools);
    for expected in [
        "Remote_HTTP_echo",
        "Remote_HTTP_fail",
        "Remote_HTTP_mixed",
        "Remote_HTTP_rpc_error",
        "Remote_HTTP_http_error",
        "Remote_HTTP_Upper-Case_Tool",
    ] {
        assert!(names.contains(expected), "missing tool `{expected}`");
    }

    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&tools, "Remote_HTTP_echo");
    let output = echo
        .execute(json!({ "text": "over http" }), &ctx)
        .await
        .expect("HTTP echo should succeed");
    assert_eq!(output.content, "echo[http]: over http");

    let fail = find_tool(&tools, "Remote_HTTP_fail");
    let error = fail
        .execute(json!({}), &ctx)
        .await
        .expect_err("isError over HTTP must fail");
    assert_eq!(error, ToolError::Other("boom from http".to_owned()));

    let mixed = find_tool(&tools, "Remote_HTTP_mixed");
    assert_eq!(
        mixed
            .execute(json!({}), &ctx)
            .await
            .expect("mixed over HTTP")
            .content,
        EXPECTED_MIXED
    );

    let rpc_error_tool = find_tool(&tools, "Remote_HTTP_rpc_error");
    match rpc_error_tool
        .execute(json!({}), &ctx)
        .await
        .expect_err("JSON-RPC error over HTTP must fail")
    {
        ToolError::Other(message) => {
            assert!(message.contains("-32000"), "missing code: {message}");
            assert!(
                message.contains("kaboom from http"),
                "missing message: {message}"
            );
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }

    let http_error_tool = find_tool(&tools, "Remote_HTTP_http_error");
    match http_error_tool
        .execute(json!({}), &ctx)
        .await
        .expect_err("HTTP 500 must fail")
    {
        ToolError::Other(message) => {
            assert!(message.contains("HTTP 500"), "missing status: {message}");
            assert!(
                message.contains("upstream exploded"),
                "missing body: {message}"
            );
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }

    let recorded = mock.recorded();
    let methods = recorded
        .iter()
        .map(|request| request.rpc_method().unwrap_or("<none>"))
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        vec![
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call",
            "tools/call",
            "tools/call",
            "tools/call",
            "tools/call",
        ]
    );

    let initialize = &recorded[0];
    assert_eq!(initialize.method, "POST");
    assert_eq!(initialize.path, "/mcp");
    assert_eq!(
        initialize.header("authorization"),
        Some("Bearer test-token")
    );
    assert_eq!(initialize.header("x-mock-header"), Some("mcp-test"));
    assert!(initialize
        .header("accept")
        .map(|value| value.contains("application/json") && value.contains("text/event-stream"))
        .unwrap_or(false));
    assert!(initialize
        .header("content-type")
        .map(|value| value.starts_with("application/json"))
        .unwrap_or(false));
    assert_eq!(initialize.header("mcp-session-id"), None);
    assert_eq!(
        initialize.body["params"]["protocolVersion"],
        json!("2025-06-18")
    );
    assert_eq!(
        initialize.body["params"]["clientInfo"]["name"],
        json!("opencode-rs")
    );
    assert_eq!(initialize.body["jsonrpc"], json!("2.0"));

    let initialized = &recorded[1];
    assert_eq!(
        initialized.body["method"],
        json!("notifications/initialized")
    );
    assert!(initialized.body.get("id").is_none());
    assert_eq!(initialized.header("mcp-session-id"), Some("sess-test-123"));
    assert_eq!(
        initialized.header("mcp-protocol-version"),
        Some("2025-06-18")
    );

    let tools_list = &recorded[2];
    assert_eq!(tools_list.body["method"], json!("tools/list"));
    assert_eq!(tools_list.header("mcp-session-id"), Some("sess-test-123"));
    assert_eq!(
        tools_list.header("mcp-protocol-version"),
        Some("2025-06-18")
    );

    let echo_call = &recorded[3];
    assert_eq!(echo_call.rpc_tool_name(), Some("echo"));
    assert_eq!(
        echo_call.body["params"]["arguments"],
        json!({ "text": "over http" })
    );
    assert_eq!(echo_call.header("mcp-session-id"), Some("sess-test-123"));
    assert_eq!(echo_call.header("authorization"), Some("Bearer test-token"));

    manager.shutdown().await;
    assert!(manager.tools().is_empty());
    let after_shutdown = mock.recorded();
    let deleted = after_shutdown
        .iter()
        .find(|request| request.method == "DELETE")
        .expect("shutdown should send a session DELETE");
    assert_eq!(deleted.header("mcp-session-id"), Some("sess-test-123"));
    mock.stop().await;
}

#[tokio::test]
async fn ambiguous_rpc_rejections_never_reinitialize_or_repeat_a_tool_post() {
    for case in [
        "wrong id",
        "array",
        "nested",
        "mixed",
        "trailing",
        "oversize",
        "duplicate",
        "unrelated",
        "echo",
        "non-json",
        "different session",
        "ambiguous content",
        "veto",
        "empty",
        "expiry",
    ] {
        let mock = HttpMock::start(HttpMode::Ambiguous404).await;
        let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "demo_echo");
        let answer = echo.execute(json!({"text":case}), &ctx).await;
        let attempts = if matches!(case, "empty" | "expiry") {
            assert_eq!(answer.unwrap().content, format!("echo[http]: {case}"));
            2
        } else {
            assert_eq!(
                answer.unwrap_err(),
                ToolError::Other(
                    "MCP HTTP error: The tool reply was lost. The tool may already have run. \
                 Check its effects before retrying."
                        .into()
                ),
                "{case}"
            );
            1
        };
        let next = echo
            .execute(json!({"text":"follow up"}), &ctx)
            .await
            .unwrap();
        assert_eq!(next.content, "echo[http]: follow up");
        let requests = mock.recorded();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some("initialize"))
                .count(),
            attempts,
            "{case}"
        );
        let calls: Vec<_> = requests
            .iter()
            .filter(|r| r.rpc_method() == Some("tools/call"))
            .collect();
        assert_eq!(calls.len(), attempts + 1, "{case}");
        assert!(calls[..attempts]
            .iter()
            .all(|r| r.body["params"]["arguments"]["text"] == case));
        assert_eq!(
            calls[attempts].body["params"]["arguments"]["text"],
            "follow up"
        );
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn legacy_method_404_keeps_the_session_on_optional_discovery() {
    let mock = HttpMock::start(HttpMode::MethodNotFound404("resources/templates/list")).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let info = manager.connect(&mock.config("demo")).await.unwrap();
    assert_eq!(info.resource_count, 3);
    assert_eq!(info.resource_template_count, 0);
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "demo_echo");
    let reply = echo
        .execute(json!({"text":"still connected"}), &ctx)
        .await
        .unwrap();
    assert_eq!(reply.content, "echo[http]: still connected");
    let requests = mock.recorded();
    let methods = requests
        .iter()
        .filter_map(RecordedHttpRequest::rpc_method)
        .filter(|m| matches!(*m, "initialize" | "resources/templates/list" | "tools/call"))
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        ["initialize", "resources/templates/list", "tools/call"]
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn legacy_method_404_requires_the_whole_bounded_reply_before_keeping_a_session() {
    let mock = HttpMock::start(HttpMode::MethodNotFound404("tools/list")).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let info = manager.connect(&mock.config("demo")).await.unwrap();
    assert_eq!(info.tool_count, http_tools().len());
    let requests = mock.recorded();
    let methods = requests
        .iter()
        .filter_map(RecordedHttpRequest::rpc_method)
        .filter(|m| matches!(*m, "initialize" | "tools/list"))
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        ["initialize", "tools/list", "initialize", "tools/list"]
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn legacy_method_404_never_replays_the_rejected_call_or_echoes_its_response() {
    for (text, attempts) in [("unavailable", 1), ("expired first", 2)] {
        let mock = HttpMock::start(HttpMode::MethodNotFound404("tools/call")).await;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        manager.connect(&mock.config("demo")).await.unwrap();
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "demo_echo");
        let error = echo.execute(json!({"text":text}), &ctx).await.unwrap_err();
        assert!(
            matches!(error, ToolError::Other(ref message) if message == "MCP error response -32601: Method not found."),
            "{error}"
        );

        let reply = echo
            .execute(json!({"text":"still connected"}), &ctx)
            .await
            .unwrap();
        assert_eq!(reply.content, "echo[http]: still connected");
        let requests = mock.recorded();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some("initialize"))
                .count(),
            attempts
        );
        let calls = requests
            .iter()
            .filter(|r| r.rpc_method() == Some("tools/call"))
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), attempts + 1);
        assert!(calls[..attempts]
            .iter()
            .all(|r| r.body["params"]["arguments"]["text"] == text));
        assert_eq!(
            calls[attempts].body["params"]["arguments"]["text"],
            "still connected"
        );
        assert!(calls
            .iter()
            .all(|r| r.header("mcp-session-id") == Some("sess-test-123")));
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn http_session_expiry_reinitializes_and_retries_once() {
    // Expiry during the startup tools/list: the transport re-initializes without the stale
    // session id and retries the list so the server still connects.
    let mock = HttpMock::start(HttpMode::SessionExpiredList).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcome = manager.connect(&mock.config("Expiring List")).await;
    let info = outcome.expect("expired tools/list should recover after one re-initialize");
    assert_eq!(info.namespace, "Expiring_List");
    assert_eq!(info.tool_count, http_tools().len());
    let recorded = mock.recorded();
    let initializes: Vec<&RecordedHttpRequest> = recorded
        .iter()
        .filter(|request| request.rpc_method() == Some("initialize"))
        .collect();
    assert_eq!(
        initializes.len(),
        2,
        "initial handshake + one re-initialize"
    );
    assert_eq!(
        initializes[0].header("mcp-session-id"),
        None,
        "the first initialize must not carry a session id"
    );
    assert_eq!(
        initializes[1].header("mcp-session-id"),
        None,
        "re-initialization must drop the expired session id"
    );
    assert_eq!(
        initializes[1].header("mcp-protocol-version"),
        None,
        "re-initialization must drop the old protocol header before negotiating"
    );
    let initialize_positions: Vec<usize> = recorded
        .iter()
        .enumerate()
        .filter(|(_, request)| request.rpc_method() == Some("initialize"))
        .map(|(index, _)| index)
        .collect();
    let list_positions: Vec<usize> = recorded
        .iter()
        .enumerate()
        .filter(|(_, request)| request.rpc_method() == Some("tools/list"))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        list_positions.len(),
        2,
        "tools/list is retried exactly once"
    );
    assert!(
        list_positions[0] < initialize_positions[1],
        "the expired tools/list precedes re-initialization"
    );
    assert!(
        initialize_positions[1] < list_positions[1],
        "the retried tools/list follows re-initialization"
    );
    let initialized_notifications = recorded
        .iter()
        .filter(|request| request.body["method"] == json!("notifications/initialized"))
        .count();
    assert_eq!(
        initialized_notifications, 2,
        "a fresh session gets a fresh initialized notification"
    );
    manager.shutdown().await;
    mock.stop().await;

    // Expiry when calling a tool: the call is re-initialized and retried transparently.
    let mock = HttpMock::start(HttpMode::SessionExpiredCall).await;
    let temp = TempDir::new().expect("temp dir");
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("Expiring Call")]).await;
    assert!(outcomes[0].is_connected());
    let tools = manager.tools();
    let echo = find_tool(&tools, "Expiring_Call_echo");
    let (ctx, _) = allowing_context(&temp);
    let output = echo
        .execute(json!({ "text": "after expiry" }), &ctx)
        .await
        .expect("tools/call should recover after re-initializing");
    assert_eq!(output.content, "echo[http]: after expiry");
    let recorded = mock.recorded();
    assert_eq!(
        recorded
            .iter()
            .filter(|request| request.rpc_method() == Some("initialize"))
            .count(),
        2,
        "initial handshake + one re-initialize on 404"
    );
    let calls: Vec<&RecordedHttpRequest> = recorded
        .iter()
        .filter(|request| request.rpc_method() == Some("tools/call"))
        .collect();
    assert_eq!(calls.len(), 2, "the expired call is retried once");
    assert_eq!(
        calls[0].header("mcp-session-id"),
        Some("sess-test-123"),
        "first call used the expired session"
    );
    assert_eq!(
        calls[1].header("mcp-session-id"),
        Some("sess-test-123"),
        "retried call uses the re-initialized session"
    );
    assert_eq!(calls[1].header("mcp-protocol-version"), Some("2025-06-18"));
    assert_eq!(calls[1].rpc_tool_name(), Some("echo"));
    manager.shutdown().await;
    mock.stop().await;

    // A persistent 404 is reported as an HTTP error after exactly one retry (no loop).
    let mock = HttpMock::start(HttpMode::AlwaysExpiredCall).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("Broken Session")]).await;
    assert!(outcomes[0].is_connected());
    let tools = manager.tools();
    let echo = find_tool(&tools, "Broken_Session_echo");
    let (ctx, _) = allowing_context(&temp);
    match echo
        .execute(json!({ "text": "forever" }), &ctx)
        .await
        .expect_err("a repeated 404 must fail cleanly")
    {
        ToolError::Other(message) => {
            assert!(message.contains("HTTP 404"), "unexpected error: {message}");
        }
        other => panic!("expected ToolError::Other, got {other:?}"),
    }
    let recorded = mock.recorded();
    assert_eq!(
        recorded
            .iter()
            .filter(|request| request.rpc_method() == Some("initialize"))
            .count(),
        2,
        "only one re-initialization is attempted"
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|request| request.rpc_method() == Some("tools/call"))
            .count(),
        2,
        "the call is retried exactly once"
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn legacy_resume_fetches_only_the_original_reply_with_one_scoped_get() {
    for input in ["success", "crlf"] {
        let mock = HttpMock::start(HttpMode::Resume).await;
        let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "demo_echo");
        let start = tokio::time::Instant::now();
        let answer = echo.execute(json!({"text": input}), &ctx).await.unwrap();
        if input == "success" {
            assert!(start.elapsed() >= Duration::from_millis(10));
        }
        assert_eq!(answer.content, "recovered");
        let next = echo
            .execute(json!({"text":"follow up"}), &ctx)
            .await
            .unwrap();
        assert_eq!(next.content, "echo[http]: follow up");
        manager.shutdown().await;
        let requests = mock.recorded();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some("initialize"))
                .count(),
            1
        );
        let calls: Vec<_> = requests
            .iter()
            .filter(|r| r.rpc_method() == Some("tools/call"))
            .collect();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].body["params"]["arguments"]["text"], input);
        assert_eq!(calls[1].body["params"]["arguments"]["text"], "follow up");
        let reads: Vec<_> = requests.iter().filter(|r| r.method == "GET").collect();
        assert_eq!(reads.len(), 1);
        let get = reads[0];
        assert_eq!(get.path, calls[0].path);
        assert!(get.body.is_null());
        assert_eq!(get.header("accept"), Some("text/event-stream"));
        assert_eq!(get.header("last-event-id"), Some("p1"));
        for header in [
            "authorization",
            "mcp-session-id",
            "mcp-protocol-version",
            "x-mock-header",
        ] {
            assert!(get.header(header).is_some());
            assert_eq!(get.header(header), calls[0].header(header));
        }
        assert!(requests
            .iter()
            .filter(|r| r.method != "GET")
            .all(|r| r.header("last-event-id").is_none()));
        mock.stop().await;
    }
}

#[tokio::test]
async fn legacy_resume_rejects_bad_primers_or_a_changed_owner_before_get() {
    for input in [
        "truncated",
        "repeated id",
        "two primers",
        "nonempty",
        "bad retry",
        "bad id",
        "stale",
    ] {
        check_failed_resume(input, 0).await;
    }
}

#[tokio::test]
async fn legacy_resume_never_replays_for_refusal_misdirection_or_ambiguous_frames() {
    for input in [
        "refused",
        "auth",
        "redirect",
        "wrong id",
        "other session",
        "other method",
        "mixed",
        "wrong type",
        "callback",
        "duplicate",
        "incomplete",
    ] {
        check_failed_resume(input, 1).await;
    }
}

async fn check_failed_resume(input: &str, gets: usize) {
    let mock = HttpMock::start(HttpMode::Resume).await;
    let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "demo_echo");
    let error = echo.execute(json!({"text":input}), &ctx).await.unwrap_err();
    assert_eq!(
        error,
        ToolError::Other(
            "MCP HTTP error: The tool reply was lost. The tool may already have run. \
         Check its effects before retrying."
                .into()
        ),
        "{input}"
    );
    let requests = mock.recorded();
    assert_eq!(
        requests.iter().filter(|r| r.method == "GET").count(),
        gets,
        "{input}"
    );
    for method in ["initialize", "tools/list", "tools/call"] {
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some(method))
                .count(),
            1,
            "{input}: {method}"
        );
    }
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn legacy_resume_never_takes_an_oauth_token_from_the_original_or_a_new_profile() {
    use opencode_integrations::mcp::{OAuthTokenStore, StoredServerAuth, StoredTokens};
    for signed_in in [true, false] {
        let temp = TempDir::new().unwrap();
        let store = OAuthTokenStore::new(temp.path().join("profiles"));
        let manager = McpManager::with_timeout(SMALL_TIMEOUT).with_oauth_store(store.clone());
        let gate = Arc::new(PromptGate::default());
        let mock = HttpMock::start_with_gate(HttpMode::Resume, Some(gate.clone())).await;
        let profile = |token: &str| StoredServerAuth {
            server_url: mock.url(),
            resource: None,
            client: None,
            discovery: None,
            updated_at: 0,
            tokens: StoredTokens {
                access_token: token.into(),
                ..Default::default()
            },
        };
        let mut config = mock.config("demo");
        if signed_in {
            config.headers.remove("Authorization");
            store.write_server("demo", &profile("test-token")).unwrap();
        }
        manager.connect(&config).await.unwrap();
        let (ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "demo_echo");
        let call = echo.execute(json!({"text":"profile"}), &ctx);
        tokio::pin!(call);
        tokio::select! {
            () = gate.arrived.notified()=>{},
            early = &mut call=>panic!("POST not gated: {early:?}"),
        }
        store.write_server("demo", &profile("NEW_PROFILE")).unwrap();
        gate.release.notify_one();
        let answer = call.await;
        if signed_in {
            assert!(
                matches!(answer,Err(ToolError::Other(reason)) if reason.contains("may already have run"))
            );
        } else {
            assert_eq!(answer.unwrap().content, "recovered");
        }
        let requests = mock.recorded();
        assert_eq!(
            requests.iter().filter(|r| r.method == "GET").count(),
            usize::from(!signed_in)
        );
        assert!(requests
            .iter()
            .all(|r| r.header("authorization") == Some("Bearer test-token")));
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some("tools/call"))
                .count(),
            1
        );
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn legacy_resume_honors_cancellation_and_never_shortens_a_retry_to_fit() {
    for cancel in [true, false] {
        let gate = Arc::new(PromptGate::default());
        let mock = HttpMock::start_with_gate(HttpMode::Resume, Some(gate.clone())).await;
        let mut config = mock.config("demo");
        config.timeout.execution =
            opencode_integrations::mcp::McpTimeout::from_millis(if cancel { 5000 } else { 300 });
        let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "demo_echo");
        let input = if cancel { "success" } else { "retry later" };
        let request = echo.execute(json!({"text":input}), &ctx);
        tokio::pin!(request);
        if cancel {
            tokio::select! {
                ()=gate.arrived.notified()=>{},
                early=&mut request=>panic!("GET was not gated: {early:?}"),
            }
            ctx.cancel.cancel();
            assert_eq!(request.await.unwrap_err(), ToolError::Cancelled);
            gate.release.notify_one();
        } else {
            assert!(matches!(request.await, Err(ToolError::Timeout(_))));
        }
        let requests = mock.recorded();
        assert_eq!(
            requests.iter().filter(|r| r.method == "GET").count(),
            usize::from(cancel)
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some("tools/call"))
                .count(),
            1
        );
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn http_uncertain_tool_outcome_when_the_sse_stream_ends_before_the_matching_reply() {
    for message in ["no response", "unrelated reply"] {
        check_lost_tool_reply(message).await;
    }
}

#[tokio::test]
async fn http_uncertain_tool_outcome_when_transport_fails_after_the_server_receives_the_post() {
    for message in ["no headers", "truncated JSON", "truncated SSE"] {
        check_lost_tool_reply(message).await;
    }
}

async fn check_lost_tool_reply(message: &str) {
    let mock = HttpMock::start(HttpMode::LostToolReply).await;
    let mut config = mock.config("demo");
    config.url = Some(format!("{}?route=PRIVATE_ENDPOINT", mock.url()));
    let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "demo_echo");
    let issue = echo
        .execute(json!({"text":message}), &ctx)
        .await
        .unwrap_err();

    // A separate deliberate call can still use the same connection.
    let next = echo
        .execute(json!({"text":"still connected"}), &ctx)
        .await
        .unwrap();
    assert_eq!(next.content, "echo[http]: still connected");
    let requests = mock.recorded();
    assert!(requests.iter().all(|r| r.method == "POST"));
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.rpc_method() == Some("initialize"))
            .count(),
        1
    );
    let calls = requests
        .iter()
        .filter(|r| r.rpc_method() == Some("tools/call"))
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].body["params"]["arguments"]["text"], message);
    assert_eq!(
        calls[1].body["params"]["arguments"]["text"],
        "still connected"
    );
    assert!(calls
        .iter()
        .all(|r| r.header("mcp-session-id") == Some("sess-test-123")));
    assert_eq!(
        issue,
        ToolError::Other(
            "MCP HTTP error: The tool reply was lost. The tool may already have run. \
             Check its effects before retrying."
                .into()
        )
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_uncertain_tool_outcome_respects_cancellation_and_the_execution_budget() {
    for cancel in [true, false] {
        let gate = Arc::new(PromptGate::default());
        let mock = HttpMock::start_with_gate(HttpMode::LostToolReply, Some(gate.clone())).await;
        let mut config = mock.config("demo");
        config.timeout.execution = opencode_integrations::mcp::McpTimeout::from_millis(2_000);
        let (manager, _) = connected_manager(config, SMALL_TIMEOUT).await;
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "demo_echo");
        let request = echo.execute(json!({"text":"no headers"}), &ctx);
        tokio::pin!(request);
        tokio::select! {
            () = gate.arrived.notified() => {},
            early = &mut request => panic!("tool was not gated: {early:?}"),
        }
        if cancel {
            ctx.cancel.cancel();
            assert_eq!(request.await.unwrap_err(), ToolError::Cancelled);
        } else {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(3)).await;
            tokio::time::resume();
            assert!(matches!(request.await, Err(ToolError::Timeout(_))));
        }
        gate.release.notify_one();
        assert_eq!(
            mock.recorded()
                .iter()
                .filter(|r| r.rpc_method() == Some("tools/call"))
                .count(),
            1
        );
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn http_uncertain_tool_outcome_preserves_known_errors_and_final_sse_frames() {
    let mock = HttpMock::start(HttpMode::LostToolReply).await;
    let (manager, _) = connected_manager(mock.config("demo"), SMALL_TIMEOUT).await;
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "demo_echo");
    let refusal = echo
        .execute(json!({"text":"refused"}), &ctx)
        .await
        .unwrap_err();
    assert!(matches!(refusal, ToolError::Other(reason)
            if reason.contains("HTTP 403") && !reason.contains("may already have run")));
    let rpc_error = find_tool(&manager.tools(), "demo_rpc_error");
    assert_eq!(
        rpc_error.execute(json!({}), &ctx).await.unwrap_err(),
        ToolError::Other("MCP error response -32000: kaboom from http".into())
    );
    let reply = echo
        .execute(json!({"text":"final frame"}), &ctx)
        .await
        .unwrap();
    assert_eq!(reply.content, "echo[http]: final frame");
    assert_eq!(
        mock.recorded()
            .iter()
            .filter(|r| r.rpc_method() == Some("tools/call"))
            .count(),
        3
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_sse_transport_parses_events() {
    let mock = HttpMock::start(HttpMode::Sse).await;
    let temp = TempDir::new().expect("temp dir");
    let (manager, info) = connected_manager(mock.config("SSE Server"), SMALL_TIMEOUT).await;
    assert_eq!(info.namespace, "SSE_Server");
    assert_eq!(info.tool_count, http_tools().len());
    let tools = manager.tools();
    assert!(tool_names(&tools).contains("SSE_Server_echo"));

    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&tools, "SSE_Server_echo");
    let output = echo
        .execute(json!({ "text": "streamed" }), &ctx)
        .await
        .expect("SSE echo should succeed");
    assert_eq!(output.content, "echo[http]: streamed");

    let mixed = find_tool(&tools, "SSE_Server_mixed");
    assert_eq!(
        mixed
            .execute(json!({}), &ctx)
            .await
            .expect("SSE mixed content")
            .content,
        EXPECTED_MIXED
    );

    let fail = find_tool(&tools, "SSE_Server_fail");
    assert_eq!(
        fail.execute(json!({}), &ctx)
            .await
            .expect_err("isError over SSE must fail"),
        ToolError::Other("boom from http".to_owned())
    );

    let recorded = mock.recorded();
    assert!(recorded
        .iter()
        .filter(|request| request.rpc_method() == Some("tools/call"))
        .all(|request| request.header("mcp-session-id") == Some("sess-test-123")));
    assert_eq!(
        recorded
            .iter()
            .filter(|request| request.rpc_method() == Some("tools/list"))
            .count(),
        1
    );

    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_permission_denial_prevents_tools_call() {
    let mock = HttpMock::start(HttpMode::Json).await;
    let temp = TempDir::new().expect("temp dir");
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("Guarded HTTP")]).await;
    assert!(outcomes[0].is_connected(), "server should connect");
    let tools = manager.tools();
    let echo = find_tool(&tools, "Guarded_HTTP_echo");

    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
    let ctx = tool_context(&temp, requester.clone(), CancellationToken::new());
    let error = echo
        .execute(json!({ "text": "nope" }), &ctx)
        .await
        .expect_err("denied permission must reject the call");
    assert_eq!(
        error,
        ToolError::PermissionDenied {
            action: PermissionAction::Mcp,
            target: "Guarded_HTTP_echo".to_owned(),
        }
    );
    let requests = requester.recorded();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].action, PermissionAction::Mcp);
    assert_eq!(requests[0].target, "Guarded_HTTP_echo");
    assert_eq!(requests[0].description.as_deref(),
        Some("Call “echo” on “Guarded HTTP” through an HTTP connection.\nSends 1 text value. Values are hidden."));

    // The server must never have seen a tools/call request.
    let before_allow = mock.recorded();
    assert!(!before_allow
        .iter()
        .any(|request| request.rpc_method() == Some("tools/call")));
    assert_eq!(
        before_allow
            .iter()
            .filter(|request| request.rpc_method() == Some("tools/list"))
            .count(),
        1
    );

    requester.set_decision(PermissionDecision::Allow);
    let output = echo
        .execute(json!({ "text": "now allowed" }), &ctx)
        .await
        .expect("allowed HTTP call should succeed");
    assert_eq!(output.content, "echo[http]: now allowed");
    let after_allow = mock.recorded();
    assert_eq!(
        after_allow
            .iter()
            .filter(|request| request.rpc_method() == Some("tools/call"))
            .count(),
        1
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_initialize_error_and_unreachable_server_are_skipped() {
    let failing = HttpMock::start(HttpMode::InitError).await;

    // Grab a port with no listener behind it to exercise a connection refusal.
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("bind unused port");
    let unused_addr = listener.local_addr().expect("unused address");
    drop(listener);
    let unreachable =
        McpServerConfig::streamable_http("Unreachable", format!("http://{unused_addr}/mcp"));

    let manager = McpManager::with_timeout(Duration::from_secs(5));
    let started = Instant::now();
    let outcomes = manager
        .connect_all(&[failing.config("Bad HTTP"), unreachable])
        .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "fast HTTP failures should not wait for the startup timeout: {elapsed:?}"
    );

    assert_eq!(outcomes.len(), 2);
    match &outcomes[0] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "Bad HTTP");
            assert!(error.contains("HTTP 500"), "missing status: {error}");
            assert!(
                error.contains("mock initialize failure"),
                "missing body: {error}"
            );
        }
        other => panic!("expected HTTP init failure, got {other:?}"),
    }
    match &outcomes[1] {
        McpServerOutcome::Failed { name, error } => {
            assert_eq!(name, "Unreachable");
            assert!(
                error.contains("MCP HTTP error"),
                "missing transport detail: {error}"
            );
        }
        other => panic!("expected unreachable failure, got {other:?}"),
    }
    assert!(manager.tools().is_empty());
    assert!(manager.servers().is_empty());
    manager.shutdown().await;
    failing.stop().await;
}

#[tokio::test]
async fn http_paginated_tools_list_is_followed() {
    let mock = HttpMock::start(HttpMode::Paginated).await;
    let (manager, info) = connected_manager(mock.config("Paged HTTP"), SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 4);
    assert_eq!(
        tool_names(&manager.tools()),
        [
            "Paged_HTTP_echo",
            "Paged_HTTP_fail",
            "Paged_HTTP_mixed",
            "Paged_HTTP_Upper-Case_Tool",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
    );

    let lists = mock
        .recorded()
        .into_iter()
        .filter(|request| request.rpc_method() == Some("tools/list"))
        .collect::<Vec<_>>();
    assert_eq!(lists.len(), 2);
    assert!(lists[0].body.get("params").is_some());
    assert_eq!(lists[1].body["params"]["cursor"], json!("http-page-2"));

    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "Paged_HTTP_echo");
    assert_eq!(
        echo.execute(json!({ "text": "pages" }), &ctx)
            .await
            .expect("paged HTTP echo")
            .content,
        "echo[http]: pages"
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn stdio_scrubs_provider_api_key_env_vars_from_the_child_environment() {
    // A dummy `*_API_KEY` variable in the parent process stands in for a real
    // provider key. It must not be inherited by the MCP child unless the
    // trusted server config explicitly sets it.
    std::env::set_var(MOCK_SCRUB_ENV, "dummy-not-a-secret");
    let temp = TempDir::new().expect("temp dir");

    let config = stdio_config("Scrub", "normal", Some(temp.path()));
    let (manager, _info) = connected_manager(config, SMALL_TIMEOUT).await;
    let (ctx, _requester) = allowing_context(&temp);
    let tools = manager.tools();
    let whereami = find_tool(&tools, "Scrub_whereami");
    let output = whereami
        .execute(json!({}), &ctx)
        .await
        .expect("whereami should succeed");
    assert!(
        output.content.contains("api_key=unset"),
        "provider-key-like variable leaked into the MCP child: {output:?}"
    );
    assert!(
        !output.content.contains("dummy-not-a-secret"),
        "dummy key leaked into MCP output: {output:?}"
    );
    manager.shutdown().await;

    // An explicit entry in the trusted server config may still pass the value.
    let mut explicit = stdio_config("ScrubExplicit", "normal", Some(temp.path()));
    explicit
        .env
        .insert(MOCK_SCRUB_ENV.to_owned(), "explicit-value".to_owned());
    let (manager, _info) = connected_manager(explicit, SMALL_TIMEOUT).await;
    let tools = manager.tools();
    let whereami = find_tool(&tools, "ScrubExplicit_whereami");
    let output = whereami
        .execute(json!({}), &ctx)
        .await
        .expect("whereami should succeed");
    std::env::remove_var(MOCK_SCRUB_ENV);
    assert!(
        output.content.contains("api_key=explicit-value"),
        "explicit config.env should pass through: {output:?}"
    );
    manager.shutdown().await;
}

// ---------------------------------------------------------------------------
// T57 — MCP prompts, resources and server instructions
// ---------------------------------------------------------------------------

fn extras_config(name: &str, mode: &str) -> McpServerConfig {
    stdio_config(name, mode, None)
}

fn connected_info(outcomes: Vec<McpServerOutcome>) -> opencode_integrations::mcp::McpServerInfo {
    match outcomes.into_iter().next() {
        Some(McpServerOutcome::Connected(info)) => info,
        other => panic!("expected a connected server, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_prompts_resources_instructions_are_cached_and_bounded() {
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let info = connected_info(
        manager
            .connect_all(&[extras_config("demo", "extras")])
            .await,
    );
    assert_eq!(info.tool_count, 7);
    assert_eq!(
        info.prompt_count, 4,
        "malformed prompt skipped; pages followed"
    );
    assert_eq!(
        info.resource_count, 3,
        "malformed resource skipped; pages followed"
    );
    assert_eq!(info.resource_template_count, 1);
    assert!(info.has_instructions);

    // Instructions: captured, trimmed, sorted and rendered as a bounded section.
    let instructions = manager.instructions();
    assert_eq!(instructions.len(), 1);
    assert_eq!(instructions[0].server, "demo");
    assert!(instructions[0]
        .instructions
        .contains("Follow the demo server instructions."));
    let section = render_instructions_section(&instructions).expect("instructions section");
    assert!(section.contains("## MCP server: demo"));
    assert!(section.contains("Second line."));
    assert!(section.contains("untrusted guidance"));

    // Prompt definitions and unique slash-command names.
    let prompts = manager.prompts();
    let names: Vec<(&str, &str)> = prompts
        .iter()
        .map(|prompt| (prompt.command.as_str(), prompt.name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            ("demo:huge", "huge"),
            ("demo:ping", "ping"),
            ("demo:review", "review"),
            ("demo:slow", "slow"),
        ]
    );
    let review = prompts
        .iter()
        .find(|prompt| prompt.name == "review")
        .expect("review prompt");
    assert_eq!(review.server, "demo");
    assert_eq!(review.title.as_deref(), Some("Code Review"));
    assert_eq!(review.arguments.len(), 2);
    assert!(review.arguments[0].required);
    assert_eq!(review.argument_hint(), "<topic> [style]");
    assert_eq!(review.usage(), "/demo:review <topic> [style]");
    let ping = prompts
        .iter()
        .find(|prompt| prompt.name == "ping")
        .expect("ping prompt");
    assert!(ping.arguments.is_empty());

    // prompts/get: text, embedded resource, assistant role prefix, media placeholder.
    let mut args = BTreeMap::new();
    args.insert("topic".to_owned(), "src/lib.rs".to_owned());
    args.insert("style".to_owned(), "short".to_owned());
    let result = manager
        .get_prompt("demo", "review", &args)
        .await
        .expect("prompts/get");
    assert_eq!(result.messages.len(), 5);
    assert!(result.messages[0]
        .content
        .contains("Review \"src/lib.rs\" (style: short) with the demo server."));
    assert_eq!(result.messages[1].role, McpPromptRole::Assistant);
    assert!(result.messages[1]
        .content
        .contains("Assistant checklist: be precise."));
    assert!(result.messages[2]
        .content
        .contains("[image: image/png, 8 base64 chars]"));
    assert!(result.messages[3]
        .content
        .contains("Embedded prompt notes for src/lib.rs"));
    assert!(result.messages[4]
        .content
        .contains("[resource: file:///prompt-blob.bin, application/octet-stream, 8 base64 chars]"));
    assert!(result
        .text
        .contains("Assistant: Assistant checklist: be precise."));
    assert!(
        !result.text.contains("QUJDRA=="),
        "base64 payloads never reach the prompt: {}",
        result.text
    );
    assert!(result
        .submission_text()
        .starts_with("MCP prompt · demo/review\n\n"));
    assert!(result.text.contains("src/lib.rs"));
    assert_eq!(result.description.as_deref(), Some("Review prompt result"));
    assert!(!result.truncated);

    // Missing required / unknown arguments never reach the server.
    let missing = manager
        .get_prompt("demo", "review", &BTreeMap::new())
        .await
        .expect_err("missing args");
    assert!(
        matches!(missing, McpError::InvalidPromptArguments { .. }),
        "{missing:?}"
    );
    let message = missing.to_string();
    assert!(
        message.contains("missing required argument(s): topic"),
        "{message}"
    );
    assert!(
        message.contains("Usage: /demo:review <topic> [style]"),
        "{message}"
    );
    let mut unknown = BTreeMap::new();
    unknown.insert("topic".to_owned(), "x".to_owned());
    unknown.insert("bogus".to_owned(), "y".to_owned());
    let unknown_error = manager
        .get_prompt("demo", "review", &unknown)
        .await
        .expect_err("unknown argument");
    assert!(
        unknown_error
            .to_string()
            .contains("unknown argument `bogus`"),
        "{unknown_error}"
    );

    // Unknown prompt / server errors are clean and contextual.
    let unknown_prompt = manager
        .get_prompt("demo", "nope", &BTreeMap::new())
        .await
        .expect_err("unknown prompt");
    assert!(
        unknown_prompt
            .to_string()
            .contains("is not offered by this server"),
        "{unknown_prompt}"
    );
    let unknown_server = manager
        .get_prompt("other", "review", &BTreeMap::new())
        .await
        .expect_err("unknown server");
    assert!(matches!(
        unknown_server,
        McpError::ServerNotConnected { .. }
    ));

    // Oversized prompt results are truncated on a UTF-8 boundary with a notice.
    let huge = manager
        .get_prompt("demo", "huge", &BTreeMap::new())
        .await
        .expect("huge prompt");
    assert!(huge.truncated);
    assert!(
        huge.text.len() <= MAX_PROMPT_TOTAL_BYTES + 200,
        "huge prompt len {}",
        huge.text.len()
    );
    assert!(huge.text.contains("MCP prompt truncated"));

    // Resource catalog (live) and startup cache: pages followed, malformed skipped.
    let catalog = manager
        .resource_catalog(Some("demo"))
        .await
        .expect("catalog");
    let uris: Vec<&str> = catalog
        .resources
        .iter()
        .map(|resource| resource.uri.as_str())
        .collect();
    assert_eq!(
        uris,
        vec!["file:///notes.md", "file:///blob.bin", "file:///big.txt"]
    );
    assert_eq!(catalog.templates.len(), 1);
    assert_eq!(catalog.templates[0].uri_template, "file:///{name}");
    assert_eq!(
        catalog.resources[0].mime_type.as_deref(),
        Some("text/markdown")
    );
    assert_eq!(catalog.resources[1].size, Some(8));
    assert!(catalog.errors.is_empty());
    assert_eq!(manager.cached_resources(Some("demo")).len(), 3);
    assert_eq!(manager.cached_resource_templates(Some("demo")).len(), 1);

    // resources/read: text, blob, multi-part, oversized, missing and invalid URI.
    let notes = manager
        .read_resource("demo", "file:///notes.md")
        .await
        .expect("read notes");
    assert_eq!(
        notes.contents[0].text.as_deref(),
        Some("# Notes\nhello from demo")
    );
    assert_eq!(
        notes.contents[0].mime_type.as_deref(),
        Some("text/markdown")
    );
    assert!(!notes.truncated);
    let blob = manager
        .read_resource("demo", "file:///blob.bin")
        .await
        .expect("read blob");
    assert_eq!(blob.contents[0].blob_base64.as_deref(), Some("QUJDRA=="));
    let multi = manager
        .read_resource("demo", "file:///multi")
        .await
        .expect("read multi");
    assert_eq!(multi.contents.len(), 2);
    assert_eq!(multi.contents[1].blob_base64.as_deref(), Some("QUJDRA=="));
    let big = manager
        .read_resource("demo", "file:///big.txt")
        .await
        .expect("read big");
    assert!(big.truncated);
    let big_text = big.contents[0].text.as_deref().expect("big text");
    assert!(
        big_text.len() <= MAX_RESOURCE_READ_BYTES + 200,
        "big text len {}",
        big_text.len()
    );
    assert!(big_text.contains("truncated"));
    let missing_resource = manager
        .read_resource("demo", "file:///missing")
        .await
        .expect_err("missing resource");
    assert!(
        matches!(missing_resource, McpError::ResourceNotAvailable { .. }),
        "{missing_resource:?}"
    );
    assert!(
        missing_resource.to_string().contains("file:///missing"),
        "{missing_resource}"
    );
    let invalid = manager
        .read_resource("demo", "file:///bad\nuri")
        .await
        .expect_err("invalid uri");
    assert!(matches!(invalid, McpError::InvalidResourceUri { .. }));

    // read_resource_auto resolves the server from cached lists and returns a
    // clean error when the single server has no such URI.
    let auto = manager
        .read_resource_auto("file:///notes.md", None)
        .await
        .expect("auto read");
    assert_eq!(auto.server, "demo");
    let auto_missing = manager
        .read_resource_auto("file:///nope", None)
        .await
        .expect_err("auto missing");
    assert!(
        matches!(auto_missing, McpError::ResourceNotAvailable { .. }),
        "{auto_missing:?}"
    );

    // Unknown server on catalog / read.
    assert!(matches!(
        manager
            .resource_catalog(Some("ghost"))
            .await
            .expect_err("ghost catalog"),
        McpError::ServerNotConnected { .. }
    ));
    assert!(matches!(
        manager
            .read_resource("ghost", "file:///notes.md")
            .await
            .expect_err("ghost read"),
        McpError::ServerNotConnected { .. }
    ));

    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_tools_are_read_only_and_gated_by_read_permission() {
    let temp = TempDir::new().expect("temp dir");
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager
        .connect_all(&[extras_config("demo", "extras")])
        .await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(ListMcpResourcesTool::new(manager.clone())),
        Arc::new(ReadMcpResourceTool::new(manager.clone())),
    ];
    for tool in &tools {
        assert!(
            tool.is_read_only(),
            "{} must stay read-only so Plan/Explore keep it",
            tool.name()
        );
        assert_eq!(
            tool.permission_action(),
            Some(PermissionAction::Read),
            "{} uses the Read action",
            tool.name()
        );
        assert_eq!(tool.definition().name, tool.name());
    }
    let listing = find_tool(&tools, LIST_MCP_RESOURCES_TOOL);
    let reading = find_tool(&tools, READ_MCP_RESOURCE_TOOL);

    // Denied: the Read action targets are recorded and the server is never reached.
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
    let ctx = tool_context(&temp, requester.clone(), CancellationToken::new());
    let denied = listing
        .execute(json!({}), &ctx)
        .await
        .expect_err("denied listing");
    assert!(
        matches!(
            denied,
            ToolError::PermissionDenied {
                action: PermissionAction::Read,
                ..
            }
        ),
        "{denied:?}"
    );
    let denied_read = reading
        .execute(json!({"uri": "file:///notes.md"}), &ctx)
        .await
        .expect_err("denied read");
    assert!(
        matches!(
            denied_read,
            ToolError::PermissionDenied {
                action: PermissionAction::Read,
                ..
            }
        ),
        "{denied_read:?}"
    );
    let recorded = requester.recorded();
    assert_eq!(recorded[0].action, PermissionAction::Read);
    assert_eq!(recorded[0].target, "mcp resources");
    assert_eq!(recorded[1].action, PermissionAction::Read);
    assert_eq!(recorded[1].target, "mcp resource: file:///notes.md");

    // PermissionEngine policy: `read` pattern rules allow listing but an unmatched
    // read target (`Ask`) becomes a denial in NonInteractive mode.
    let rules = vec![permission_rule(
        PermissionAction::Read,
        "mcp resources*",
        PermissionEffect::Allow,
    )];
    let engine = Arc::new(
        PermissionEngine::new(EventBus::default(), rules, PermissionMode::NonInteractive)
            .expect("permission engine"),
    );
    let ctx = tool_context(&temp, engine, CancellationToken::new());
    let listed = listing
        .execute(json!({"server": "demo"}), &ctx)
        .await
        .expect("mcp resources rule allows listing");
    let text = listed.content;
    assert!(text.contains("untrusted external data"));
    assert!(text.contains("Resource: file:///notes.md"));
    assert!(text.contains("Template: file:///{name}"));
    assert!(text.contains("read_mcp_resource"));
    let asked = reading
        .execute(json!({"server": "demo", "uri": "file:///notes.md"}), &ctx)
        .await
        .expect_err("unmatched read rule asks, denied non-interactively");
    assert!(
        matches!(asked, ToolError::PermissionDenied { .. }),
        "{asked:?}"
    );

    // Allowed by explicit read rules: server-scoped and auto-resolved reads work.
    let rules = vec![
        permission_rule(
            PermissionAction::Read,
            "mcp resource:*",
            PermissionEffect::Allow,
        ),
        permission_rule(
            PermissionAction::Read,
            "mcp resources*",
            PermissionEffect::Allow,
        ),
    ];
    let engine = Arc::new(
        PermissionEngine::new(EventBus::default(), rules, PermissionMode::NonInteractive)
            .expect("permission engine"),
    );
    let ctx = tool_context(&temp, engine, CancellationToken::new());
    let read = reading
        .execute(json!({"server": "demo", "uri": "file:///notes.md"}), &ctx)
        .await
        .expect("allowed read");
    assert!(read.content.contains("untrusted external data"));
    assert!(read.content.contains("# Notes\nhello from demo"));
    assert!(read.content.contains("MIME: text/markdown"));
    let auto = reading
        .execute(json!({"uri": "file:///blob.bin"}), &ctx)
        .await
        .expect("allowed auto read");
    assert!(auto.content.contains("MIME: application/octet-stream"));
    assert!(auto.content.contains("QUJDRA=="));

    // Clean errors: invalid shape, unknown URI/server and an unconnected manager.
    let invalid = reading
        .execute(json!({}), &ctx)
        .await
        .expect_err("missing uri");
    assert!(
        matches!(invalid, ToolError::InvalidArguments(_)),
        "{invalid:?}"
    );
    let unknown = reading
        .execute(json!({"uri": "file:///nope", "server": "demo"}), &ctx)
        .await
        .expect_err("unknown uri");
    assert!(unknown.to_string().contains("file:///nope"), "{unknown}");
    let ghost = listing
        .execute(json!({"server": "ghost"}), &ctx)
        .await
        .expect_err("ghost server");
    assert!(
        ghost.to_string().contains("`ghost` is not connected"),
        "{ghost}"
    );

    manager.shutdown().await;
    let after_shutdown = listing
        .execute(json!({}), &ctx)
        .await
        .expect_err("no servers after shutdown");
    assert!(
        after_shutdown
            .to_string()
            .contains("No MCP servers are connected."),
        "{after_shutdown}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_tools_preflight_each_server_before_any_resource_request() {
    let temp = TempDir::new().unwrap();
    let alpha = HttpMock::start(HttpMode::AlternateResources).await;
    let beta = HttpMock::start(HttpMode::Extras).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager
        .connect_all(&[beta.config("beta"), alpha.config("alpha")])
        .await;
    assert!(
        outcomes.iter().all(McpServerOutcome::is_connected),
        "{outcomes:?}"
    );
    let listing = ListMcpResourcesTool::new(manager.clone());
    let reading = ReadMcpResourceTool::new(manager.clone());
    let before = (alpha.recorded().len(), beta.recorded().len());
    let policy = PermissionEngine::new(
        EventBus::default(),
        vec![
            permission_rule(
                PermissionAction::Read,
                "mcp resource*",
                PermissionEffect::Allow,
            ),
            permission_rule(
                PermissionAction::Read,
                "mcp resources: beta",
                PermissionEffect::Deny,
            ),
            permission_rule(
                PermissionAction::Read,
                "mcp resource: beta:*",
                PermissionEffect::Deny,
            ),
        ],
        PermissionMode::NonInteractive,
    )
    .unwrap();
    let ctx = tool_context(&temp, Arc::new(policy), CancellationToken::new());
    for args in [json!({}), json!({"server":"beta"})] {
        let err = listing.execute(args, &ctx).await.unwrap_err();
        assert!(
            matches!(err, ToolError::PermissionDenied { target, .. } if target == "mcp resources: beta")
        );
    }
    for args in [
        json!({"uri":"file:///blob.bin"}),
        json!({"server":"beta","uri":"file:///blob.bin"}),
    ] {
        let err = reading.execute(args, &ctx).await.unwrap_err();
        assert!(
            matches!(err, ToolError::PermissionDenied { target, .. } if target == "mcp resource: beta:file:///blob.bin")
        );
    }
    assert_eq!((alpha.recorded().len(), beta.recorded().len()), before);
    let listed = listing
        .execute(json!({"server":"alpha"}), &ctx)
        .await
        .unwrap();
    assert!(listed.content.contains("Server: alpha"));
    assert!(!listed.content.contains("Server: beta"));
    assert_eq!(beta.recorded().len(), before.1);

    let (ctx, requester) = allowing_context(&temp);
    let listed = listing.execute(json!({}), &ctx).await.unwrap();
    assert!(listed.content.contains("Server: alpha"));
    assert!(listed.content.contains("Server: beta"));
    assert_eq!(
        requester
            .recorded()
            .iter()
            .map(|request| request.target.as_str())
            .collect::<Vec<_>>(),
        [
            "mcp resources",
            "mcp resources: alpha",
            "mcp resources: beta"
        ]
    );
    manager.shutdown().await;
    alpha.stop().await;
    beta.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omitted_resource_server_never_probes_or_retries_another_connection() {
    let temp = TempDir::new().unwrap();
    let alpha = HttpMock::start(HttpMode::AlternateResources).await;
    let beta = HttpMock::start(HttpMode::Extras).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager
        .connect_all(&[alpha.config("alpha"), beta.config("beta")])
        .await;
    assert!(
        outcomes.iter().all(McpServerOutcome::is_connected),
        "{outcomes:?}"
    );
    let reading = ReadMcpResourceTool::new(manager.clone());
    let (ctx, requester) = allowing_context(&temp);
    let read_uris = |mock: &HttpMock| {
        mock.recorded()
            .into_iter()
            .filter(|request| request.rpc_method() == Some("resources/read"))
            .map(|request| request.body["params"]["uri"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };

    // Both servers advertise notes. Neither advertises multi, but either
    // would return its contents if the client tried an unscoped read.
    for uri in ["file:///notes.md", "file:///multi"] {
        let err = reading.execute(json!({"uri":uri}), &ctx).await.unwrap_err();
        assert!(
            err.to_string().contains("Specify server explicitly"),
            "{err}"
        );
        assert!(manager.read_resource_auto(uri, None).await.is_err());
    }
    assert!(read_uris(&alpha).is_empty());
    assert!(read_uris(&beta).is_empty());
    let stale = reading
        .execute(json!({"uri":"file:///missing"}), &ctx)
        .await
        .unwrap_err();
    assert!(stale.to_string().contains("resource not found"), "{stale}");
    assert_eq!(read_uris(&alpha), ["file:///missing"]);
    assert!(read_uris(&beta).is_empty());
    let explicit = reading
        .execute(json!({"server":"alpha","uri":"file:///notes.md"}), &ctx)
        .await
        .unwrap();
    assert!(explicit.content.contains("hello from demo"));
    let auto = reading
        .execute(json!({"uri":"file:///blob.bin"}), &ctx)
        .await
        .unwrap();
    assert!(auto.content.contains("QUJDRA=="));
    assert_eq!(read_uris(&alpha), ["file:///missing", "file:///notes.md"]);
    assert_eq!(read_uris(&beta), ["file:///blob.bin"]);
    let recorded = requester.recorded();
    assert_eq!(
        recorded[recorded.len() - 2].target,
        "mcp resource: file:///blob.bin"
    );
    assert_eq!(
        recorded.last().unwrap().target,
        "mcp resource: beta:file:///blob.bin"
    );

    manager.shutdown().await;
    alpha.stop().await;
    beta.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uncached_uri_can_use_the_only_resource_capable_server() {
    let temp = TempDir::new().unwrap();
    let (ctx, requester) = allowing_context(&temp);
    let resources = HttpMock::start(HttpMode::Extras).await;
    let tools = HttpMock::start(HttpMode::Json).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager
        .connect_all(&[tools.config("tools"), resources.config("docs")])
        .await;
    assert!(
        outcomes.iter().all(McpServerOutcome::is_connected),
        "{outcomes:?}"
    );
    let read = ReadMcpResourceTool::new(manager.clone())
        .execute(json!({"uri": "file:///multi"}), &ctx)
        .await
        .unwrap();
    assert!(read.content.contains("first part"));
    assert_eq!(
        requester.recorded().last().unwrap().target,
        "mcp resource: docs:file:///multi"
    );
    assert!(!tools
        .recorded()
        .iter()
        .any(|request| request.rpc_method() == Some("resources/read")));
    manager.shutdown().await;
    resources.stop().await;
    tools.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn extras_failures_are_non_fatal_isolated_and_namespaced() {
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager
        .connect_all(&[
            extras_config("broken", "extras_broken_resources"),
            extras_config("unsupported", "extras_unsupported"),
            extras_config("promptonly", "extras_no_resources"),
        ])
        .await;
    assert_eq!(outcomes.len(), 3);
    assert!(
        outcomes.iter().all(McpServerOutcome::is_connected),
        "one bad prompts/resources server must not fail startup: {outcomes:?}"
    );
    let infos: Vec<&opencode_integrations::mcp::McpServerInfo> = outcomes
        .iter()
        .filter_map(|outcome| match outcome {
            McpServerOutcome::Connected(info) => Some(info),
            _ => None,
        })
        .collect();
    assert_eq!(
        infos[0].prompt_count, 4,
        "prompts still loaded when resources fail"
    );
    assert_eq!(infos[0].resource_count, 0);
    assert_eq!(
        infos[1].prompt_count, 0,
        "method-not-found prompts list is empty"
    );
    assert_eq!(infos[1].resource_count, 0);
    assert_eq!(infos[2].prompt_count, 4);
    assert_eq!(
        infos[2].resource_count, 0,
        "server without resources capability"
    );

    // Prompts from every healthy server are namespaced; an unsupported list adds nothing.
    let prompts = manager.prompts();
    assert!(prompts
        .iter()
        .any(|prompt| prompt.server == "broken" && prompt.command == "broken:review"));
    assert!(prompts
        .iter()
        .any(|prompt| prompt.server == "promptonly" && prompt.command == "promptonly:ping"));
    assert!(!prompts.iter().any(|prompt| prompt.server == "unsupported"));

    // Aggregated catalog: one server's list error is reported, the others still contribute.
    let catalog = manager
        .resource_catalog(None)
        .await
        .expect("aggregate catalog does not fail on one bad server");
    assert!(catalog.resources.is_empty());
    assert_eq!(catalog.errors.len(), 1, "{:?}", catalog.errors);
    assert_eq!(catalog.errors[0].server, "broken");
    assert!(
        catalog.errors[0].message.contains("resources/list failed"),
        "{}",
        catalog.errors[0].message
    );
    // Explicit broken server errors cleanly; explicit unsupported server is empty.
    let broken = manager
        .resource_catalog(Some("broken"))
        .await
        .expect_err("broken server errors");
    assert!(
        broken.to_string().contains("resources/list failed"),
        "{broken}"
    );
    let unsupported = manager
        .resource_catalog(Some("unsupported"))
        .await
        .expect("method-not-found catalog is empty");
    assert!(unsupported.is_empty());
    let unsupported_read = manager
        .read_resource("unsupported", "file:///x")
        .await
        .expect_err("unsupported read");
    assert!(
        matches!(unsupported_read, McpError::ResourceNotAvailable { .. }),
        "{unsupported_read:?}"
    );
    assert!(
        unsupported_read
            .to_string()
            .contains("does not expose resources"),
        "{unsupported_read}"
    );
    let no_resources_read = manager
        .read_resource("promptonly", "file:///x")
        .await
        .expect_err("capability-less read");
    assert!(
        no_resources_read
            .to_string()
            .contains("does not expose resources"),
        "{no_resources_read}"
    );

    // list_mcp_resources over all servers still renders the healthy rows + error block.
    let temp = TempDir::new().expect("temp dir");
    let requester = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Allow));
    let ctx = tool_context(&temp, requester, CancellationToken::new());
    let listing = ListMcpResourcesTool::new(manager.clone());
    let output = listing
        .execute(json!({}), &ctx)
        .await
        .expect("aggregate listing");
    assert!(output.content.contains("untrusted external data"));
    assert!(output.content.contains("Server errors"));
    assert!(output.content.contains("broken"));

    // Same prompt names on two servers route to the right server.
    let manager2 = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager2
        .connect_all(&[
            extras_config("beta", "extras"),
            extras_config("alpha", "extras"),
        ])
        .await;
    assert!(outcomes.iter().all(McpServerOutcome::is_connected));
    let prompts = manager2.prompts();
    assert_eq!(
        prompts
            .iter()
            .filter(|prompt| prompt.name == "review")
            .map(|prompt| prompt.command.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha:review", "beta:review"]
    );
    let alpha = manager2
        .get_prompt("alpha", "ping", &BTreeMap::new())
        .await
        .expect("alpha ping");
    let beta = manager2
        .get_prompt("beta", "ping", &BTreeMap::new())
        .await
        .expect("beta ping");
    assert_eq!(alpha.text, "pong from alpha");
    assert_eq!(beta.text, "pong from beta");
    assert_ne!(alpha.submission_text(), beta.submission_text());

    manager.shutdown().await;
    manager2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn instructions_are_bounded_per_server_and_in_total() {
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager
        .connect_all(&[extras_config("big", "extras_big")])
        .await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let instructions = manager.instructions();
    assert_eq!(instructions.len(), 1);
    assert!(instructions[0].instructions.starts_with("BIGINSTRUCTIONS:"));
    assert!(
        instructions[0].instructions.len() <= MAX_INSTRUCTIONS_BYTES,
        "instructions len {}",
        instructions[0].instructions.len()
    );
    assert!(instructions[0]
        .instructions
        .contains("instructions truncated"));
    let section = render_instructions_section(&instructions).expect("section");
    assert!(
        section.len() <= MAX_INSTRUCTIONS_TOTAL_BYTES,
        "section len {}",
        section.len()
    );
    assert!(!section.contains("MCP server instructions truncated"));

    // Several servers' instructions share a 16 KiB total cap with a notice.
    let oversized: Vec<McpServerInstructions> = ["alpha", "beta", "gamma"]
        .iter()
        .map(|server| McpServerInstructions {
            server: (*server).to_owned(),
            instructions: "y".repeat(MAX_INSTRUCTIONS_BYTES),
        })
        .collect();
    let section = render_instructions_section(&oversized).expect("oversized section");
    assert!(
        section.len() <= MAX_INSTRUCTIONS_TOTAL_BYTES,
        "section len {}",
        section.len()
    );
    assert!(section.contains("MCP server instructions truncated"));
    assert!(section.contains("## MCP server: alpha"));

    // Multiple servers are rendered in caller (deterministic) order under headings.
    let sorted = vec![
        McpServerInstructions {
            server: "alpha".to_owned(),
            instructions: "Alpha guidance.".to_owned(),
        },
        McpServerInstructions {
            server: "zeta".to_owned(),
            instructions: "Zeta guidance.".to_owned(),
        },
    ];
    let section = render_instructions_section(&sorted).expect("multi section");
    let alpha = section.find("## MCP server: alpha").expect("alpha heading");
    let zeta = section.find("## MCP server: zeta").expect("zeta heading");
    assert!(alpha < zeta);
    assert!(section.contains("Alpha guidance."));
    assert!(section.contains("Zeta guidance."));
    assert_eq!(render_instructions_section(&[]), None);

    // A tools-only server contributes no instructions section.
    let plain = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = plain
        .connect_all(&[stdio_config("plain", "normal", None)])
        .await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    assert!(plain.instructions().is_empty());
    assert_eq!(render_instructions_section(&plain.instructions()), None);

    manager.shutdown().await;
    plain.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_calls_have_a_per_call_timeout() {
    let manager = McpManager::with_timeouts(SMALL_TIMEOUT, Duration::from_millis(120));
    let outcomes = manager
        .connect_all(&[extras_config("demo", "extras")])
        .await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let started = Instant::now();
    let error = manager
        .get_prompt("demo", "slow", &BTreeMap::new())
        .await
        .expect_err("slow prompt times out");
    assert!(
        matches!(
            error,
            McpError::RequestTimeout {
                operation: "prompts/get",
                ..
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("prompts/get"), "{error}");
    assert!(
        started.elapsed() < Duration::from_millis(450),
        "per-call timeout did not fire promptly: {:?}",
        started.elapsed()
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn prompt_response_shape_requires_complete_messages_before_submission() {
    let mock = HttpMock::start(HttpMode::PromptResponseShape).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&mock.config("demo")).await.unwrap();
    let args = |topic: &str| BTreeMap::from([("topic".to_owned(), topic.to_owned())]);
    for topic in ["role", "text"] {
        let error = manager
            .get_prompt("demo", "review", &args(topic))
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("No prompt messages are available"));
        assert!(!error.to_string().contains("PRIVATE"));
    }
    let report = manager
        .get_prompt("demo", "review", &args("mixed"))
        .await
        .unwrap();
    assert!(report.truncated);
    assert_eq!(report.messages.len(), 2);
    assert_eq!(report.messages[0].role, McpPromptRole::User);
    assert_eq!(report.messages[1].role, McpPromptRole::Assistant);
    assert!(report
        .text
        .starts_with("valid user\n\nAssistant: valid assistant\n\n[MCP prompt truncated"));
    assert!(!report.submission_text().contains("PRIVATE"));

    let complete = manager
        .get_prompt("demo", "review", &args("valid"))
        .await
        .unwrap();
    assert!(!complete.truncated);
    assert_eq!(complete.messages.len(), 3);
    assert_eq!(
        complete.text,
        "valid user\n\nAssistant: valid assistant\n\n[image: image/png, 8 base64 chars]"
    );
    assert_eq!(
        mock.recorded()
            .iter()
            .filter(|r| r.rpc_method() == Some("prompts/get"))
            .count(),
        4
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn resource_response_shape_reports_only_the_bad_read_and_keeps_other_tools_live() {
    let mock = HttpMock::start(HttpMode::ResourceResponseShape).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&mock.config("demo")).await.unwrap();
    let temp = TempDir::new().unwrap();
    let (ctx, requester) = allowing_context(&temp);
    let expected = "MCP protocol error: The MCP server returned an invalid resources/read response. Other tools on this server may still work.";
    let direct = manager
        .read_resource("demo", "file:///notes.md")
        .await
        .unwrap_err();
    assert_eq!(direct.to_string(), expected);

    let read = ReadMcpResourceTool::new(manager.clone());
    let failure = read
        .execute(json!({"server":"demo","uri":"file:///notes.md"}), &ctx)
        .await
        .unwrap_err();
    assert!(
        matches!(failure, ToolError::Other(ref message) if message == expected),
        "{failure}"
    );
    assert_eq!(
        requester.recorded().last().unwrap().target,
        "mcp resource: demo:file:///notes.md"
    );

    let echo = find_tool(&manager.tools(), "demo_echo");
    let output = echo
        .execute(json!({"text":"still available"}), &ctx)
        .await
        .unwrap();
    assert_eq!(output.content, "echo[http]: still available");
    let requests = mock.recorded();
    let methods = requests
        .iter()
        .filter_map(RecordedHttpRequest::rpc_method)
        .filter(|method| matches!(*method, "initialize" | "resources/read" | "tools/call"))
        .collect::<Vec<_>>();
    assert_eq!(
        methods,
        [
            "initialize",
            "resources/read",
            "resources/read",
            "tools/call"
        ]
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_extras_prompts_resources_instructions_and_session_expiry_reinit() {
    let mock = HttpMock::start(HttpMode::Extras).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let info = connected_info(manager.connect_all(&[mock.config("remote")]).await);
    assert_eq!(info.prompt_count, 4);
    assert_eq!(info.resource_count, 3);
    assert_eq!(info.resource_template_count, 1);
    assert!(info.has_instructions);
    let section =
        render_instructions_section(&manager.instructions()).expect("HTTP instructions section");
    assert!(section.contains("## MCP server: remote"));
    assert!(section.contains("HTTP demo server instructions."));
    assert!(manager
        .prompts()
        .iter()
        .any(|prompt| prompt.command == "remote:review"));
    let mut args = BTreeMap::new();
    args.insert("topic".to_owned(), "http".to_owned());
    let prompt = manager
        .get_prompt("remote", "review", &args)
        .await
        .expect("HTTP prompts/get");
    assert!(prompt
        .text
        .contains("Review \"http\" (style: default) with the demo server."));
    assert!(prompt
        .submission_text()
        .starts_with("MCP prompt · remote/review"));
    let catalog = manager
        .resource_catalog(Some("remote"))
        .await
        .expect("HTTP resource catalog");
    assert_eq!(catalog.resources.len(), 3);
    assert_eq!(catalog.templates.len(), 1);
    let notes = manager
        .read_resource("remote", "file:///notes.md")
        .await
        .expect("HTTP resources/read");
    assert!(notes.contents[0]
        .text
        .as_deref()
        .unwrap_or("")
        .contains("hello from demo"));
    let blob = manager
        .read_resource("remote", "file:///blob.bin")
        .await
        .expect("HTTP blob read");
    assert_eq!(blob.contents[0].blob_base64.as_deref(), Some("QUJDRA=="));
    let methods: Vec<String> = mock
        .recorded()
        .iter()
        .filter_map(|request| request.rpc_method().map(str::to_owned))
        .collect();
    assert!(methods.iter().any(|method| method == "prompts/list"));
    assert!(methods.iter().any(|method| method == "resources/list"));
    assert!(methods
        .iter()
        .any(|method| method == "resources/templates/list"));
    assert!(methods.iter().any(|method| method == "prompts/get"));
    assert!(methods.iter().any(|method| method == "resources/read"));
    manager.shutdown().await;
    mock.stop().await;

    // A 404 on prompts/get (expired session) re-initializes once and retries.
    let mock = HttpMock::start(HttpMode::SessionExpiredPrompt).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let prompt = manager
        .get_prompt("remote", "review", &args)
        .await
        .expect("prompts/get after session expiry");
    assert!(prompt.text.contains("Review \"http\""));
    let methods: Vec<String> = mock
        .recorded()
        .iter()
        .filter_map(|request| request.rpc_method().map(str::to_owned))
        .collect();
    assert_eq!(
        methods
            .iter()
            .filter(|method| method.as_str() == "initialize")
            .count(),
        2,
        "expected one re-initialize: {methods:?}"
    );
    assert_eq!(
        methods
            .iter()
            .filter(|method| method.as_str() == "prompts/get")
            .count(),
        2,
        "expected one retry: {methods:?}"
    );
    manager.shutdown().await;
    mock.stop().await;

    // A 404 on resources/read (expired session) re-initializes once and retries.
    let mock = HttpMock::start(HttpMode::SessionExpiredRead).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("remote")]).await;
    assert!(outcomes[0].is_connected(), "{outcomes:?}");
    let notes = manager
        .read_resource("remote", "file:///notes.md")
        .await
        .expect("resources/read after session expiry");
    assert_eq!(notes.contents.len(), 1);
    let methods: Vec<String> = mock
        .recorded()
        .iter()
        .filter_map(|request| request.rpc_method().map(str::to_owned))
        .collect();
    assert_eq!(
        methods
            .iter()
            .filter(|method| method.as_str() == "resources/read")
            .count(),
        2,
        "expected one retry after re-initialize: {methods:?}"
    );
    assert_eq!(
        methods
            .iter()
            .filter(|method| method.as_str() == "initialize")
            .count(),
        2,
        "expected one re-initialize: {methods:?}"
    );
    manager.shutdown().await;
    mock.stop().await;
}

// ---------------------------------------------------------------------------
// T87: live catalog notifications, refresh and resource subscriptions
// ---------------------------------------------------------------------------

/// Collect broadcast changes until the manager's generation reaches `target`.
async fn collect_catalog_changes(
    receiver: &mut tokio::sync::broadcast::Receiver<McpCatalogChange>,
    target: u64,
) -> Vec<McpCatalogChange> {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut seen: Vec<McpCatalogChange> = Vec::new();
    loop {
        if seen
            .last()
            .is_some_and(|change| change.generation >= target && change.generation == target)
        {
            return seen;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for MCP catalog generation {target}; saw {seen:?}"
        );
        match tokio::time::timeout(remaining, receiver.recv()).await {
            Ok(Ok(change)) => seen.push(change),
            Ok(Err(error)) => panic!("MCP catalog change channel failed: {error}"),
            Err(_) => panic!("timed out waiting for MCP catalog generation {target}; saw {seen:?}"),
        }
    }
}

/// Wait for the first broadcast change matching `predicate`.
async fn wait_for_catalog_change(
    receiver: &mut tokio::sync::broadcast::Receiver<McpCatalogChange>,
    what: &str,
    predicate: impl Fn(&McpCatalogChange) -> bool,
) -> McpCatalogChange {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for {what}");
        match tokio::time::timeout(remaining, receiver.recv()).await {
            Ok(Ok(change)) if predicate(&change) => return change,
            Ok(Ok(_)) => continue,
            Ok(Err(error)) => {
                panic!("MCP catalog change channel failed while waiting for {what}: {error}")
            }
            Err(_) => panic!("timed out waiting for {what}"),
        }
    }
}

#[tokio::test]
async fn unchanged_tool_notifications_leave_active_turns_alone_but_order_changes_are_live() {
    for (mode, reordered) in [("live_same", false), ("live_order", true)] {
        let (manager, info) =
            connected_manager(stdio_config("live", mode, None), SMALL_TIMEOUT).await;
        assert_eq!(info.tool_count, 2);
        let mut changes = manager.subscribe_changes();
        let generation = manager.tool_generation();
        let before = manager.tools();
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let args = json!({"x":"test","y":1});
        assert_eq!(
            before[0].execute(args.clone(), &ctx).await.unwrap().content,
            "pong"
        );
        // Both refreshes must be acknowledged even when an active runner
        // can keep the exact same tool inventory and call handles.
        let expected = vec![McpCatalogChangeKind::Tools, McpCatalogChangeKind::Prompts];
        let observed = collect_catalog_changes(&mut changes, expected.len() as u64).await;
        assert_eq!(
            observed.iter().map(|event| event.kind).collect::<Vec<_>>(),
            expected,
            "{mode}"
        );
        assert_eq!(
            observed
                .iter()
                .map(|event| event.generation)
                .collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(manager.catalog_generation(), expected.len() as u64);
        assert_eq!(
            manager
                .prompts()
                .into_iter()
                .map(|prompt| prompt.name)
                .collect::<Vec<_>>(),
            ["review", "summary"]
        );
        assert_eq!(manager.tool_generation(), generation + u64::from(reordered));
        let after = manager.tools();
        assert_eq!(after.len(), 2);
        assert!(Arc::ptr_eq(&before[0], &after[usize::from(reordered)]));
        assert!(Arc::ptr_eq(&before[1], &after[usize::from(!reordered)]));
        assert_eq!(before[0].execute(args, &ctx).await.unwrap().content, "pong");
        manager.shutdown().await;
    }
}

#[tokio::test]
async fn schema_refresh_reuses_unchanged_handles_but_keeps_enum_order_significant() {
    let (manager, info) =
        connected_manager(stdio_config("live", "live_schema", None), SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 2);
    let mut changes = manager.subscribe_changes();
    let before = manager.tools();
    let retained = find_tool(&before, "live_ping");
    let replaced = find_tool(&before, "live_pong");
    assert_eq!(
        retained.definition().parameters["required"],
        json!(["x", "y"])
    );
    assert_eq!(
        replaced.definition().parameters["properties"]["values"]["enum"],
        json!(["y", "x"])
    );
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let args = json!({"x":"test","y":1});
    assert_eq!(
        retained.execute(args.clone(), &ctx).await.unwrap().content,
        "pong"
    );
    assert_eq!(collect_catalog_changes(&mut changes, 4).await.len(), 4);
    let after = manager.tools();
    assert_eq!(
        tool_names(&after),
        BTreeSet::from(["live_ping".into(), "live_pong".into()])
    );
    assert!(Arc::ptr_eq(&retained, &find_tool(&after, "live_ping")));
    let replacement = find_tool(&after, "live_pong");
    assert!(!Arc::ptr_eq(&replaced, &replacement));
    assert_eq!(
        replacement.definition().parameters["properties"]["values"]["enum"],
        json!(["x", "y"])
    );
    assert!(
        matches!(replaced.execute(json!({}),&ctx).await,Err(ToolError::Other(message)) if message.contains("changed"))
    );
    assert_eq!(retained.execute(args, &ctx).await.unwrap().content, "pong");
    manager.shutdown().await;
}

#[tokio::test]
async fn hiding_a_tool_cannot_transfer_its_permission_name_to_a_colliding_tool() {
    let (manager, info) =
        connected_manager(stdio_config("live", "live_collisions", None), SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 3);
    let mut changes = manager.subscribe_changes();
    let before = manager.tools();
    let hidden = find_tool(&before, "live_read_data");
    let kept = find_tool(&before, "live_read_data_2");
    assert!(hidden.definition().description.contains("read.data"));
    assert!(kept.definition().description.contains("read/data"));
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    find_tool(&before, "live_ping")
        .execute(json!({}), &ctx)
        .await
        .unwrap();
    assert_eq!(collect_catalog_changes(&mut changes, 4).await.len(), 4);
    let after = manager.tools();
    assert_eq!(
        tool_names(&after),
        BTreeSet::from(["live_ping".to_owned(), "live_read_data_2".to_owned()])
    );
    assert!(Arc::ptr_eq(&kept, &find_tool(&after, "live_read_data_2")));
    assert!(
        matches!(hidden.execute(json!({}), &ctx).await, Err(ToolError::Other(message)) if message.contains("changed"))
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn app_gateway_metadata_without_resources_keeps_plain_results_and_tool_visibility() {
    for mode in [
        "app",
        "app_legacy_gateway",
        "app_modern_gateway",
        "app_bad_resources",
    ] {
        let manager = McpManager::with_timeout(SMALL_TIMEOUT).with_app_views(true);
        let mut config = stdio_config("wx", mode, None);
        if mode == "app_modern_gateway" {
            config.protocol = Some(opencode_integrations::mcp::McpProtocol::Modern);
        }
        let info = connected_info(manager.connect_all(std::slice::from_ref(&config)).await);
        assert_eq!(info.tool_count, 2);
        assert_eq!(
            tool_names(&manager.tools()),
            BTreeSet::from(["wx_report".to_owned(), "wx_web".to_owned()])
        );
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let report = find_tool(&manager.tools(), "wx_report");
        assert!(report.execute(json!({"fail":true}), &ctx).await.is_err());
        let out = report
            .execute(json!({"city":"Vancouver"}), &ctx)
            .await
            .unwrap();
        assert_eq!(out.content, "model fallback");
        assert!(!out.metadata.to_string().contains("view-only"));
        assert!(manager.app_views(ctx.session_id).is_empty(), "{mode}");
        manager.shutdown().await;
    }
}

#[tokio::test]
async fn app_views_are_explicit_live_and_bound_to_the_original_call_and_connection() {
    for mode in ["no_app", "app_resources", "app_legacy", "app_modern"] {
        let enabled = mode != "no_app";
        let manager = McpManager::with_timeout(SMALL_TIMEOUT).with_app_views(enabled);
        let mut config = stdio_config("wx", mode, None);
        if mode == "app_modern" {
            config.protocol = Some(opencode_integrations::mcp::McpProtocol::Modern);
        }
        let info = connected_info(manager.connect_all(std::slice::from_ref(&config)).await);
        assert_eq!(info.tool_count, 2);
        let temp = TempDir::new().unwrap();
        let (mut ctx, _) = allowing_context(&temp);
        let report = find_tool(&manager.tools(), "wx_report");
        let web = find_tool(&manager.tools(), "wx_web");
        assert!(report.execute(json!({"fail":true}), &ctx).await.is_err());
        web.execute(json!({}), &ctx).await.unwrap();
        assert!(manager.app_views(ctx.session_id).is_empty());
        let output = report
            .execute(json!({"city":"Vancouver"}), &ctx)
            .await
            .unwrap();
        assert_eq!(output.content, "model fallback");
        assert!(!output.metadata.to_string().contains("view-only"));
        assert!(manager.app_views(Uuid::new_v4()).is_empty());
        let links = manager.app_views(ctx.session_id);
        if !enabled {
            assert!(links.is_empty());
            manager.shutdown().await;
            continue;
        }
        assert_eq!(links.len(), 1);
        let link = &links[0];
        assert_eq!(link.call_id, ctx.call_id);
        assert_eq!(link.message_id, ctx.message_id);
        assert_eq!(link.tool, "wx_report");
        assert_eq!(link.server, "wx");
        assert_eq!(
            manager.app_view_target(link).as_deref(),
            Some("mcp resource: wx:ui://weather/widget")
        );
        assert!(manager.app_view_matches(link, &json!({"city":"Vancouver"}), "model fallback"));
        assert!(!manager.app_view_matches(link, &json!({"city":"Toronto"}), "model fallback"));
        assert!(!manager.app_view_matches(link, &json!({"city":"Vancouver"}), "edited"));
        let view = manager.read_app_view(link).await.unwrap();
        assert_eq!(view.html, "<h1>Local app</h1>");
        assert_eq!(view.input, json!({"city":"Vancouver"}));
        assert_eq!(view.result["_meta"]["private"], "view-only");
        assert_eq!(view.result["structuredContent"]["temperature"], 10);
        let mut changed = link.clone();
        changed.session_id = Uuid::new_v4();
        assert!(manager.read_app_view(&changed).await.is_err());
        let mut changed = link.clone();
        changed.tool = "wx_web".into();
        assert!(manager.read_app_view(&changed).await.is_err());
        ctx.message_id = Uuid::new_v4();
        report
            .execute(json!({"city":"Calgary"}), &ctx)
            .await
            .unwrap();
        assert_eq!(manager.app_views(ctx.session_id).len(), 2);
        assert!(manager.disconnect("wx").await);
        assert!(manager.app_views(ctx.session_id).is_empty());
        let _ = connected_info(manager.connect_all(&[config]).await);
        assert!(manager.read_app_view(link).await.is_err());
        manager.shutdown().await;
    }
}

#[tokio::test]
async fn app_view_storage_evicts_old_calls_and_replaces_only_an_exact_repeated_call() {
    let manager = McpManager::with_timeout(SMALL_TIMEOUT).with_app_views(true);
    let _ = connected_info(
        manager
            .connect_all(&[stdio_config("wx", "app_resources", None)])
            .await,
    );
    let temp = TempDir::new().unwrap();
    let (mut ctx, _) = allowing_context(&temp);
    let tool = find_tool(&manager.tools(), "wx_report");
    tool.execute(json!({}), &ctx).await.unwrap();
    let original = manager.app_views(ctx.session_id).remove(0);
    tool.execute(json!({"new":true}), &ctx).await.unwrap();
    let links = manager.app_views(ctx.session_id);
    assert_eq!(links.len(), 1);
    assert!(manager.read_app_view(&original).await.is_err());
    for i in 0..26 {
        ctx.call_id = format!("call-{i}");
        tool.execute(json!({"i":i}), &ctx).await.unwrap();
    }
    assert_eq!(manager.app_views(ctx.session_id).len(), 24);
    assert!(manager.read_app_view(&links[0]).await.is_err());
    manager.shutdown().await;
}

#[tokio::test]
async fn app_only_tools_never_enter_the_model_catalog_even_across_pages() {
    let (manager, info) =
        connected_manager(stdio_config("scope", "audiences", None), SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 4);
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from([
            "scope_fallback".to_owned(),
            "scope_shared".to_owned(),
            "scope_missing".to_owned(),
            "scope_model".to_owned(),
        ])
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn removed_app_only_or_redefined_handles_are_retired_even_during_approval() {
    #[derive(Default)]
    struct Gate {
        shown: tokio::sync::Notify,
        allow: tokio::sync::Notify,
    }
    #[async_trait]
    impl PermissionRequester for Gate {
        async fn request(
            &self,
            _: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.shown.notify_one();
            self.allow.notified().await;
            Ok(PermissionDecision::Allow)
        }
    }

    let (manager, info) =
        connected_manager(stdio_config("live", "live_visibility", None), SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 3);
    let mut changes = manager.subscribe_changes();
    let before = manager.tools();
    let ping = find_tool(&before, "live_ping");
    let pong = find_tool(&before, "live_pong");
    let other = find_tool(&before, "live_other");
    let temp = TempDir::new().unwrap();
    let gate = Arc::new(Gate::default());
    let pending = tool_context(&temp, gate.clone(), CancellationToken::new());
    let old = ping.clone();
    let call = tokio::spawn(async move { old.execute(json!({}), &pending).await });
    tokio::time::timeout(SMALL_TIMEOUT, gate.shown.notified())
        .await
        .unwrap();
    let (ctx, requests) = allowing_context(&temp);
    assert_eq!(pong.execute(json!({}), &ctx).await.unwrap().content, "ping");
    assert_eq!(collect_catalog_changes(&mut changes, 4).await.len(), 4);
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from(["live_pong".to_owned(), "live_other".to_owned()])
    );
    gate.allow.notify_one();
    assert!(
        matches!(call.await.unwrap(), Err(ToolError::Other(message)) if message.contains("changed"))
    );
    for retired in [&ping, &other] {
        assert!(
            matches!(retired.execute(json!({}), &ctx).await, Err(ToolError::Other(message)) if message.contains("changed"))
        );
    }
    assert_eq!(requests.recorded().len(), 1);
    assert_eq!(pong.execute(json!({}), &ctx).await.unwrap().content, "ping");
    assert!(manager.disconnect("live").await);
    assert!(
        matches!(pong.execute(json!({}), &ctx).await, Err(ToolError::Other(message)) if message.contains("closed"))
    );
    assert_eq!(requests.recorded().len(), 2);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_list_changed_refreshes_catalog_without_reconnect_and_publishes_generation() {
    let (manager, info) =
        connected_manager(stdio_config("live", "live", None), SMALL_TIMEOUT).await;
    assert_eq!(
        info.tool_count, 1,
        "connect-time cache starts with one tool"
    );
    assert_eq!(info.prompt_count, 1);
    assert_eq!(info.resource_count, 1);
    assert_eq!(info.resource_template_count, 0);
    assert_eq!(manager.catalog_generation(), 0);
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from(["live_ping".to_owned()])
    );
    assert_eq!(
        manager
            .cached_resources(Some("live"))
            .iter()
            .map(|resource| resource.uri.as_str())
            .collect::<Vec<_>>(),
        vec!["file:///demo.txt"]
    );
    let mut changes = manager.subscribe_changes();

    let initial_tools = manager.tool_generation();
    // The first tools/call makes the mock push tools/prompts/resources list_changed,
    // resources/updated plus unknown/malformed notifications. The connection is not reopened.
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let ping = find_tool(&manager.tools(), "live_ping");
    let first = ping.execute(json!({}), &ctx).await.expect("first ping");
    assert_eq!(first.content, "pong");

    let applied = collect_catalog_changes(&mut changes, 4).await;
    assert_eq!(
        applied
            .iter()
            .map(|change| (change.kind, change.generation, change.server.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (McpCatalogChangeKind::Tools, 1, "live"),
            (McpCatalogChangeKind::Prompts, 2, "live"),
            (McpCatalogChangeKind::Resources, 3, "live"),
            (McpCatalogChangeKind::ResourceUpdated, 4, "live"),
        ],
        "malformed/unknown/cancelled notifications must not publish changes: {applied:?}"
    );
    let updated = &applied[3];
    assert_eq!(updated.uri.as_deref(), Some("file:///new.txt"));
    assert_eq!(updated.subscription_id, None);
    assert_eq!(manager.catalog_generation(), 4);

    // Only the new tools and the new public URI can change runner guidance.
    // Prompt metadata and resources/updated leave that inventory alone.
    assert_eq!(manager.tool_generation(), initial_tools + 2);

    // Tools: the cache was replaced in place (same manager, same connection) and the new tool is callable.
    let names = tool_names(&manager.tools());
    assert_eq!(
        names,
        BTreeSet::from(["live_ping".to_owned(), "live_pong".to_owned()])
    );
    let pong = find_tool(&manager.tools(), "live_pong");
    assert_eq!(
        pong.execute(json!({}), &ctx)
            .await
            .expect("new tool call")
            .content,
        "ping"
    );

    // Prompts: new prompt is cached and callable through get_prompt.
    let prompt_names: Vec<String> = manager
        .prompts()
        .into_iter()
        .map(|prompt| prompt.name)
        .collect();
    assert_eq!(
        prompt_names,
        vec!["review".to_owned(), "summary".to_owned()]
    );
    let prompt = manager
        .get_prompt("live", "summary", &BTreeMap::new())
        .await
        .expect("new prompt get");
    assert!(prompt
        .submission_text()
        .contains("Live prompt summary body."));

    // Resources/templates: refreshed cache, live read of the new resource.
    let resources = manager.cached_resources(Some("live"));
    assert_eq!(
        resources
            .iter()
            .map(|resource| resource.uri.as_str())
            .collect::<Vec<_>>(),
        vec!["file:///demo.txt", "file:///new.txt"]
    );
    assert_eq!(manager.cached_resource_templates(Some("live")).len(), 1);
    let live = manager
        .servers()
        .into_iter()
        .find(|server| server.name == "live")
        .expect("live server info");
    assert_eq!(live.tool_count, 2);
    assert_eq!(live.prompt_count, 2);
    assert_eq!(live.resource_count, 2);
    assert_eq!(live.resource_template_count, 1);
    let read = manager
        .read_resource("live", "file:///new.txt")
        .await
        .expect("read new resource");
    assert_eq!(
        read.contents.first().and_then(|part| part.text.as_deref()),
        Some("new resource body")
    );

    // Subscriptions: subscribe/unsubscribe update manager state and publish changes.
    manager
        .subscribe_resource("live", "file:///new.txt")
        .await
        .expect("subscribe new resource");
    let subscribed = wait_for_catalog_change(&mut changes, "subscription change", |change| {
        change.kind == McpCatalogChangeKind::Subscriptions
    })
    .await;
    assert_eq!(subscribed.generation, 5);
    assert_eq!(subscribed.uri.as_deref(), Some("file:///new.txt"));
    assert_eq!(
        manager.subscriptions(None),
        vec![McpResourceSubscription {
            server: "live".to_owned(),
            uri: "file:///new.txt".to_owned()
        }]
    );
    manager
        .unsubscribe_resource("live", "file:///new.txt")
        .await
        .expect("unsubscribe new resource");
    let unsubscribed = wait_for_catalog_change(&mut changes, "unsubscribe change", |change| {
        change.kind == McpCatalogChangeKind::Subscriptions
    })
    .await;
    assert_eq!(unsubscribed.generation, 6);
    assert!(manager.subscriptions(None).is_empty());

    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_failed_refresh_keeps_previous_cache_and_connection_survives_malformed_notifications()
{
    let (manager, _) =
        connected_manager(stdio_config("live", "live_broken", None), SMALL_TIMEOUT).await;
    let initial_tools = manager.tool_generation();
    let mut changes = manager.subscribe_changes();
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    let ping = find_tool(&manager.tools(), "live_ping");
    assert_eq!(
        ping.execute(json!({}), &ctx)
            .await
            .expect("first ping")
            .content,
        "pong"
    );

    // The three list refetches fail (`-32000`); only the resources/updated notification is applied.
    let updated = wait_for_catalog_change(
        &mut changes,
        "resource updated after failed refreshes",
        |change| change.kind == McpCatalogChangeKind::ResourceUpdated,
    )
    .await;
    assert_eq!(updated.uri.as_deref(), Some("file:///new.txt"));
    assert_eq!(updated.generation, 1);
    assert_eq!(
        manager.catalog_generation(),
        1,
        "failed refetches never bump the generation"
    );
    assert_eq!(manager.tool_generation(), initial_tools);

    let names = tool_names(&manager.tools());
    assert_eq!(names, BTreeSet::from(["live_ping".to_owned()]));
    assert_eq!(
        manager
            .prompts()
            .into_iter()
            .map(|prompt| prompt.name)
            .collect::<Vec<_>>(),
        vec!["review".to_owned()]
    );
    assert_eq!(manager.cached_resources(Some("live")).len(), 1);
    assert!(manager.cached_resource_templates(Some("live")).is_empty());
    let info = manager
        .servers()
        .into_iter()
        .find(|server| server.name == "live")
        .expect("live server info");
    assert_eq!(
        (info.tool_count, info.prompt_count, info.resource_count),
        (1, 1, 1)
    );

    // Unknown/malformed notifications did not kill the connection: the old tool still works.
    let (ctx2, _) = allowing_context(&temp);
    assert_eq!(
        find_tool(&manager.tools(), "live_ping")
            .execute(json!({}), &ctx2)
            .await
            .expect("ping after failed refresh")
            .content,
        "pong"
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_slow_refresh_keeps_old_tools_until_the_new_list_is_applied() {
    let (manager, _) =
        connected_manager(stdio_config("live", "live_slow", None), SMALL_TIMEOUT).await;
    let mut changes = manager.subscribe_changes();
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    find_tool(&manager.tools(), "live_ping")
        .execute(json!({}), &ctx)
        .await
        .expect("first ping");

    // While the slow tools/list refetch is in flight the previous tool list stays readable and
    // the generation has not moved yet.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from(["live_ping".to_owned()]),
        "old cache must stay until the refresh apply"
    );
    assert_eq!(manager.catalog_generation(), 0);

    let applied = collect_catalog_changes(&mut changes, 4).await;
    assert_eq!(applied.len(), 4);
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from(["live_ping".to_owned(), "live_pong".to_owned()])
    );
    assert_eq!(manager.catalog_generation(), 4);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resource_subscription_errors_and_agent_tools_follow_mcp_permission_and_read_only_rules() {
    let (manager, _) = connected_manager(stdio_config("live", "live", None), SMALL_TIMEOUT).await;
    // Unknown server / malformed URI / URI rejected by the server are clean errors.
    assert_eq!(
        manager
            .subscribe_resource("missing", "file:///demo.txt")
            .await,
        Err(McpError::ServerNotConnected {
            server: "missing".to_owned()
        })
    );
    assert!(matches!(
        manager.subscribe_resource("live", "").await,
        Err(McpError::InvalidResourceUri { .. })
    ));
    match manager.subscribe_resource("live", "file:///missing").await {
        Err(McpError::ResourceNotAvailable { uri, message }) => {
            assert_eq!(uri, "file:///missing");
            assert!(message.contains("rejected"), "{message}");
        }
        other => panic!("expected ResourceNotAvailable, got {other:?}"),
    }
    match manager
        .unsubscribe_resource("live", "file:///missing")
        .await
    {
        Err(McpError::ResourceNotAvailable { uri, .. }) => assert_eq!(uri, "file:///missing"),
        other => panic!("expected ResourceNotAvailable, got {other:?}"),
    }
    assert!(
        manager.subscriptions(None).is_empty(),
        "failed subscriptions are never recorded"
    );

    // Agent tools: mutating, Plan/Explore-excluded, `Mcp`-action gated, schema present.
    let temp = TempDir::new().expect("temp dir");
    let subscribe = SubscribeMcpResourceTool::new(manager.clone());
    let unsubscribe = UnsubscribeMcpResourceTool::new(manager.clone());
    assert_eq!(subscribe.name(), SUBSCRIBE_MCP_RESOURCE_TOOL);
    assert_eq!(unsubscribe.name(), UNSUBSCRIBE_MCP_RESOURCE_TOOL);
    assert!(!subscribe.is_read_only());
    assert!(!unsubscribe.is_read_only());
    assert_eq!(subscribe.permission_action(), Some(PermissionAction::Mcp));
    assert_eq!(unsubscribe.permission_action(), Some(PermissionAction::Mcp));
    let schema = subscribe.definition().parameters;
    assert_eq!(schema["required"], json!(["server", "uri"]));
    assert!(subscribe
        .definition()
        .description
        .contains("resources/subscribe"));

    // Plan mode refuses before any permission prompt or `resources/subscribe` request.
    let (mut plan_ctx, plan_requester) = allowing_context(&temp);
    plan_ctx.agent_mode = AgentMode::Plan;
    let blocked = subscribe
        .execute(
            json!({"server": "live", "uri": "file:///demo.txt"}),
            &plan_ctx,
        )
        .await
        .expect_err("Plan must not subscribe");
    assert!(matches!(blocked, ToolError::Unsupported(_)), "{blocked:?}");
    assert!(plan_requester.recorded().is_empty());
    assert!(manager.subscriptions(None).is_empty());

    // Denied `Mcp` permission: no request reaches the server.
    let deny = Arc::new(RecordingPermissionRequester::new(PermissionDecision::Deny));
    let deny_ctx = tool_context(&temp, deny.clone(), CancellationToken::new());
    let denied = subscribe
        .execute(
            json!({"server": "live", "uri": "file:///demo.txt"}),
            &deny_ctx,
        )
        .await
        .expect_err("denied subscribe");
    assert!(
        matches!(denied, ToolError::PermissionDenied { .. }),
        "{denied:?}"
    );
    let request = deny.recorded();
    assert_eq!(request[0].action, PermissionAction::Mcp);
    assert_eq!(request[0].target, "mcp subscribe: live:file:///demo.txt");
    assert!(manager.subscriptions(None).is_empty());

    // Allowed: subscribe then unsubscribe through the tools.
    let (ctx, requester) = allowing_context(&temp);
    let outcome = subscribe
        .execute(json!({"server": "live", "uri": "file:///demo.txt"}), &ctx)
        .await
        .expect("subscribe tool");
    assert!(outcome.content.contains("Subscribed"));
    assert_eq!(
        manager.subscriptions(Some("live")),
        vec![McpResourceSubscription {
            server: "live".to_owned(),
            uri: "file:///demo.txt".to_owned()
        }]
    );
    let outcome = unsubscribe
        .execute(json!({"server": "live", "uri": "file:///demo.txt"}), &ctx)
        .await
        .expect("unsubscribe tool");
    assert!(outcome.content.contains("Unsubscribed"));
    assert!(manager.subscriptions(None).is_empty());
    let recorded = requester.recorded();
    assert_eq!(recorded[0].action, PermissionAction::Mcp);
    assert_eq!(recorded[0].target, "mcp subscribe: live:file:///demo.txt");
    assert_eq!(recorded[1].action, PermissionAction::Mcp);
    assert_eq!(recorded[1].target, "mcp unsubscribe: live:file:///demo.txt");
    assert!(recorded[0]
        .description
        .as_deref()
        .unwrap()
        .contains("notify this session"));
    assert!(recorded[1]
        .description
        .as_deref()
        .unwrap()
        .contains("stop sending updates"));
    assert!(recorded
        .iter()
        .all(|row| !row.description.as_deref().unwrap().contains("file:")));

    // Invalid arguments keep the contract message shape.
    let invalid = subscribe
        .execute(json!({"server": "live"}), &ctx)
        .await
        .expect_err("missing uri");
    assert!(
        matches!(invalid, ToolError::InvalidArguments(_)),
        "{invalid:?}"
    );
    let empty = subscribe
        .execute(json!({"server": "live", "uri": "  "}), &ctx)
        .await
        .expect_err("empty uri");
    assert!(matches!(empty, ToolError::InvalidInput(_)), "{empty:?}");
    manager.shutdown().await;

    // A resource-capable server that does not implement subscribe/unsubscribe answers -32601:
    // both calls become a clean "does not support resource subscriptions" error.
    let (extras, _) =
        connected_manager(stdio_config("extras", "extras", None), SMALL_TIMEOUT).await;
    for error in [
        extras
            .subscribe_resource("extras", "file:///demo.txt")
            .await,
        extras
            .unsubscribe_resource("extras", "file:///demo.txt")
            .await,
    ] {
        match error {
            Err(McpError::ResourceNotAvailable { uri, message }) => {
                assert_eq!(uri, "file:///demo.txt");
                assert!(
                    message.contains("does not support resource subscriptions"),
                    "{message}"
                );
            }
            other => panic!("expected ResourceNotAvailable, got {other:?}"),
        }
    }
    // A tools/prompts-only server (no resources capability) is rejected before any request.
    let (no_resources, _) = connected_manager(
        stdio_config("prompts_only", "extras_no_resources", None),
        SMALL_TIMEOUT,
    )
    .await;
    match no_resources
        .subscribe_resource("prompts_only", "file:///demo.txt")
        .await
    {
        Err(McpError::ResourceNotAvailable { message, .. }) => {
            assert!(message.contains("does not expose resources"), "{message}");
        }
        other => panic!("expected ResourceNotAvailable, got {other:?}"),
    }
    extras.shutdown().await;
    no_resources.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_sse_response_notifications_refresh_catalogs_without_reconnect() {
    let mock = HttpMock::start(HttpMode::LiveSse).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("live")]).await;
    assert!(
        outcomes[0].is_connected(),
        "live HTTP mock should connect: {outcomes:?}"
    );
    assert_eq!(manager.cached_resources(Some("live")).len(), 3);
    let mut changes = manager.subscribe_changes();
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);

    // The `tools/call` SSE response carries tools/prompts/resources list_changed before the tool
    // result. The response itself must still resolve (the tool call succeeds) and the manager
    // must refetch all three catalogs on the same HTTP session.
    let echo = find_tool(&manager.tools(), "live_echo");
    let outcome = echo
        .execute(json!({ "text": "over sse" }), &ctx)
        .await
        .expect("tools/call with interleaved notifications");
    assert_eq!(outcome.content, "echo[http]: over sse");

    let applied = collect_catalog_changes(&mut changes, 3).await;
    assert_eq!(
        applied.iter().map(|change| change.kind).collect::<Vec<_>>(),
        vec![
            McpCatalogChangeKind::Tools,
            McpCatalogChangeKind::Prompts,
            McpCatalogChangeKind::Resources,
        ],
        "all three list_changed notifications were applied: {applied:?}"
    );
    let names = tool_names(&manager.tools());
    assert!(
        names.contains("live_live_extra"),
        "new HTTP tool missing after refresh: {names:?}"
    );
    assert!(
        manager
            .prompts()
            .iter()
            .any(|prompt| prompt.name == "live_summary"),
        "new HTTP prompt missing after refresh"
    );
    assert!(
        manager
            .cached_resources(Some("live"))
            .iter()
            .any(|resource| resource.uri == "file:///live.txt"),
        "new HTTP resource missing after refresh"
    );
    let info = manager
        .servers()
        .into_iter()
        .find(|server| server.name == "live")
        .expect("live server info");
    assert_eq!(info.tool_count, names.len());
    assert!(
        mock.recorded()
            .iter()
            .filter(|request| request.rpc_method() == Some("initialize"))
            .count()
            == 1,
        "the refresh reused the existing HTTP session (no re-initialize)"
    );
    // The connection is still usable after the interleaved-notification response.
    assert_eq!(
        find_tool(&manager.tools(), "live_echo")
            .execute(json!({ "text": "again" }), &ctx)
            .await
            .expect("second echo")
            .content,
        "echo[http]: again"
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_get_notification_stream_refreshes_catalogs_without_reconnect() {
    let mock = HttpMock::start(HttpMode::LiveGet).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    // Subscribe before connecting: the GET stream can deliver the notifications while the
    // connect-time extras are still being fetched, so capture every change from the start.
    let mut changes = manager.subscribe_changes();
    let outcomes = manager.connect_all(&[mock.config("live")]).await;
    assert!(
        outcomes[0].is_connected(),
        "live GET-stream HTTP mock should connect: {outcomes:?}"
    );
    assert!(manager.cached_resources(Some("live")).len() >= 3);

    // The server advertises listChanged, so the client opens the standalone GET SSE stream after
    // initialize; the three list_changed notifications arrive there (no tools/call involved).
    let applied = collect_catalog_changes(&mut changes, 3).await;
    assert_eq!(
        applied.iter().map(|change| change.kind).collect::<Vec<_>>(),
        vec![
            McpCatalogChangeKind::Tools,
            McpCatalogChangeKind::Prompts,
            McpCatalogChangeKind::Resources,
        ],
        "GET stream notifications refreshed all three catalogs: {applied:?}"
    );
    let names = tool_names(&manager.tools());
    assert!(
        names.contains("live_live_extra"),
        "new tool missing after GET-stream refresh: {names:?}"
    );
    assert!(
        manager
            .prompts()
            .iter()
            .any(|prompt| prompt.name == "live_summary"),
        "new prompt missing after GET-stream refresh"
    );
    assert!(
        manager
            .cached_resources(Some("live"))
            .iter()
            .any(|resource| resource.uri == "file:///live.txt"),
        "new resource missing after GET-stream refresh"
    );
    let recorded = mock.recorded();
    let get_requests: Vec<_> = recorded
        .iter()
        .filter(|request| request.method == "GET")
        .collect();
    assert!(
        !get_requests.is_empty(),
        "the client opened the standalone notification stream"
    );
    let get = get_requests[0];
    assert_eq!(get.path, "/mcp");
    assert_eq!(get.header("accept"), Some("text/event-stream"));
    assert_eq!(get.header("authorization"), Some("Bearer test-token"));
    assert_eq!(get.header("mcp-session-id"), Some("sess-test-123"));
    assert_eq!(get.header("mcp-protocol-version"), Some("2025-06-18"));
    assert!(
        recorded
            .iter()
            .filter(|request| request.rpc_method() == Some("initialize"))
            .count()
            == 1,
        "the refresh reused the existing session (no re-initialize)"
    );
    // The connection still serves regular requests after the stream refresh.
    assert!(manager
        .resource_catalog(Some("live"))
        .await
        .expect("resource catalog after GET refresh")
        .resources
        .iter()
        .any(|resource| resource.uri == "file:///live.txt"));
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_server_without_list_changed_capabilities_gets_no_notification_stream() {
    // Existing modes advertise only `{}` capabilities: the client must not open a GET stream
    // (and the pre-T87 request/response behaviour stays byte-for-byte the same).
    let mock = HttpMock::start(HttpMode::Json).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let outcomes = manager.connect_all(&[mock.config("plain")]).await;
    assert!(outcomes[0].is_connected());
    let temp = TempDir::new().expect("temp dir");
    let (ctx, _) = allowing_context(&temp);
    find_tool(&manager.tools(), "plain_echo")
        .execute(json!({ "text": "hello" }), &ctx)
        .await
        .expect("plain echo");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        mock.recorded()
            .iter()
            .all(|request| request.method != "GET"),
        "no standalone GET stream for servers without listChanged/subscribe capabilities"
    );
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_redirects_never_forward_mcp_requests_or_expose_endpoint_credentials() {
    let other = HttpMock::start(HttpMode::Json).await;
    let origin = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let url = format!(
        "http://{}/mcp?key=SOURCE_SECRET",
        origin.local_addr().unwrap()
    );
    let target = format!("{}?key=TARGET_SECRET", other.url());
    let server = tokio::spawn(async move {
        let (mut stream, _) = origin.accept().await.unwrap();
        let request = read_http_request(&mut stream).await.unwrap().unwrap();
        assert_eq!(request.rpc_method(), Some("initialize"));
        let response = format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {target}\r\nContent-Length: 13\r\nConnection: close\r\n\r\nTARGET_SECRET");
        stream.write_all(response.as_bytes()).await.unwrap();
    });
    let mut config = McpServerConfig::streamable_http("redirect", url.clone());
    config
        .headers
        .insert("X-Service-Key".to_owned(), "HEADER_SECRET".to_owned());
    let manager = McpManager::with_timeout(Duration::from_secs(5));
    let error = manager.connect(&config).await.unwrap_err().to_string();
    server.await.unwrap();
    assert!(other.recorded().is_empty());
    assert!(error.contains("307"), "{error}");
    assert!(!error.contains("SECRET"));
    let refused = manager.connect(&config).await.unwrap_err().to_string();
    assert!(!refused.contains("SOURCE_SECRET"));
    assert!(manager.tools().is_empty());
    manager.shutdown().await;
    other.stop().await;
}

#[tokio::test]
async fn http_error_diagnostic_is_bounded_even_when_the_body_never_finishes() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let config = McpServerConfig::streamable_http(
        "partial",
        format!("http://{}/mcp", listener.local_addr().unwrap()),
    );
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_http_request(&mut stream).await.unwrap().unwrap();
        let response = format!(
            "HTTP/1.1 500 Error\r\nContent-Length: 99999999\r\n\r\nfixture failed {}HIDDEN_TAIL",
            ".".repeat(1300)
        );
        stream.write_all(response.as_bytes()).await.unwrap();
        std::future::pending::<()>().await;
    });
    let manager = McpManager::with_timeout(Duration::from_secs(5));
    let error = manager.connect(&config).await.unwrap_err().to_string();
    assert!(
        error.contains("HTTP 500") && error.contains("fixture failed"),
        "{error}"
    );
    assert!(!error.contains("HIDDEN_TAIL"));
    server.abort();
    manager.shutdown().await;
}

#[path = "mcp/documents.rs"]
mod documents;
#[path = "mcp/images.rs"]
mod images;
#[path = "mcp/recordings.rs"]
mod recordings;

#[path = "mcp/forms.rs"]
mod forms;
#[path = "mcp/header_mismatch.rs"]
mod header_mismatch;

fn modern_reply(id: &Value, method: &str, params: &Value) -> Value {
    let meta = &params["_meta"];
    if method == "initialize" {
        return rpc_error(id, -32601, "use discovery");
    }
    if meta["io.modelcontextprotocol/protocolVersion"] != "2026-07-28"
        || meta["io.modelcontextprotocol/clientInfo"]["name"] != "opencode-rs"
        || !meta["io.modelcontextprotocol/clientCapabilities"]["extensions"]
            ["io.modelcontextprotocol/events"]
            .is_object()
    {
        return rpc_error(id, -32022, "missing metadata");
    }
    let result = match method {
        "server/discover" => json!({
            "resultType":"complete", "supportedVersions":["2026-07-28"], "ttlMs":1000,
            "capabilities":{"tools":{},"extensions":{"io.modelcontextprotocol/events":{}}},
            "instructions":"Current protocol fixture"
        }),
        "tools/list" => json!({
            "resultType":"complete", "ttlMs":1000, "tools":[
                {"name":"ping","description":"return a string","inputSchema":{
                    "type":"object", "properties":{
                        "place":{"type":"object","properties":{
                            "label":{"type":"string","x-mcp-header":"Place"}
                        }},
                        "count":{"type":"integer","x-mcp-header":"Count"},
                        "omit":{"type":"string","x-mcp-header":"Omit"}
                    }
                }},
                {"name":"badname","inputSchema":{"type":"object","properties":{
                    "client":{"type":"string","x-mcp-header":"X\r\nFoo"}
                }}},
                {"name":"ambiguous","inputSchema":{"type":"object","properties":{
                    "left":{"type":"boolean","x-mcp-header":"Test"},
                    "right":{"type":"string","x-mcp-header":"test"}
                }}},
                {"name":"conditional","inputSchema":{"oneOf":[{"properties":{
                    "left":{"type":"boolean","x-mcp-header":"Test"}
                }}]}}
            ]
        }),
        "tools/call" if params["arguments"]["place"]["label"] == "mcp-form" => forms::reply(params),
        "tools/call" => json!({"resultType":"complete","content":[{"type":"text","text":"pong"}]}),
        "events/poll"
            if params["name"] == "skip"
                && params["cursor"].is_null()
                && params.get("arguments").is_none()
                && params.get("maxAgeMs").is_none() =>
        {
            json!({
                "resultType":"complete","events":[],"hasMore":false,"nextPollMs":3000,"truncated":false
            })
        }
        "events/list" if params.get("cursor").is_none() => json!({
            "resultType":"complete", "ttlMs":100, "events":[
                {"name":"issue.opened","description":"new issue","delivery":["poll","push"],
                 "inputSchema":{"type":"object"},"payloadSchema":{"type":"object"}},
                {"name":"skip","delivery":["poll"],"inputSchema":{},"payloadSchema":{}},
                {"name":"malformed","delivery":["push"],"inputSchema":[],"payloadSchema":{}}
            ],"nextCursor":"second"
        }),
        "events/list" if params["cursor"] == "second" => json!({
            "resultType":"complete","ttlMs":100,"events":[
                {"name":"issue.closed","delivery":["push"],"inputSchema":{},"payloadSchema":{}}
            ]
        }),
        _ => return rpc_error(id, -32601, "unexpected method"),
    };
    rpc_result(id, result)
}

#[tokio::test]
async fn modern_discovery_canonicalizes_schemas_without_bypassing_header_checks() {
    let mut config = stdio_config("modern", "modern_schema", None);
    config.protocol = Some(opencode_integrations::mcp::McpProtocol::Modern);
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    assert_eq!(info.tool_count, 1);
    let tool = find_tool(&manager.tools(), "modern_ping");
    let schema = tool.definition().parameters;
    assert_eq!(schema["required"], json!(["count", "place"]));
    assert_eq!(
        schema["properties"]["place"]["properties"]["label"]["x-mcp-header"],
        "Place"
    );
    assert_eq!(schema["properties"]["count"]["x-mcp-header"], "Count");
    manager.shutdown().await;
}

#[tokio::test]
async fn stateless_stdio_negotiates_discovers_push_events_and_checks_permission() {
    use opencode_integrations::mcp::{ListMcpEventsTool, McpProtocol};
    let temp = TempDir::new().unwrap();
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    for (name, protocol) in [
        ("explicit", Some(McpProtocol::Modern)),
        ("auto", Some(McpProtocol::Auto)),
        ("existing", None),
    ] {
        let mut config = stdio_config(name, "modern", None);
        config.protocol = protocol;
        let info = manager.connect(&config).await.unwrap();
        assert_eq!(info.tool_count, 1);
        assert!(info.has_instructions);
        let (ctx, _) = allowing_context(&temp);
        assert_eq!(
            find_tool(&manager.tools(), &format!("{name}_ping"))
                .execute(json!({}), &ctx)
                .await
                .unwrap()
                .content,
            "pong"
        );
    }
    assert!(manager.supports_events());
    let events = ListMcpEventsTool::new(manager.clone());
    assert!(events.is_read_only());
    assert_eq!(events.definition().name, "list_mcp_events");
    let (ctx, permissions) = allowing_context(&temp);
    let result = events
        .execute(json!({"server":"auto"}), &ctx)
        .await
        .unwrap();
    let data: Value = serde_json::from_str(&result.content).unwrap();
    assert_eq!(data["events"].as_array().unwrap().len(), 2);
    assert_eq!(data["events"][0]["server"], "auto");
    assert_eq!(data["events"][0]["event"], "issue.opened");
    assert_eq!(data["events"][1]["event"], "issue.closed");
    assert_eq!(data["events"][0]["args"]["type"], "object");
    assert_eq!(data["events"][0]["data"]["type"], "object");
    assert_eq!(data["truncated"], false);
    assert!(data["notice"].as_str().unwrap().contains("untrusted"));
    assert_eq!(permissions.recorded()[0].action, PermissionAction::Mcp);
    permissions.set_decision(PermissionDecision::Deny);
    assert!(events
        .execute(json!({"server":"auto"}), &ctx)
        .await
        .is_err());
    assert!(events
        .execute(json!({"server":"auto","subscribe":true}), &ctx)
        .await
        .is_err());
    manager.shutdown().await;
    assert!(!manager.supports_events());
}

// Each accepted control socket belongs to one freshly spawned process.
async fn discovery_request(listener: &TcpListener, method: &str) -> (TcpStream, Value) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    tokio::time::timeout(SMALL_TIMEOUT, async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], method);
        assert!(request["id"].is_u64());
        (reader.into_inner(), request)
    })
    .await
    .expect("expected a fresh handshake")
}

async fn elapse_discovery_budget(socket: &mut TcpStream) {
    // Advance only after the real child has received the request. Two
    // advances exceed one startup window but not two separate windows.
    socket.write_all(b"\n").await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
}

enum DiscoveryCase {
    Recover,
    Stall,
    QuotedId,
    Mixed,
    OtherError,
    ExplicitRefusal,
}

async fn check_late_discovery(case: DiscoveryCase) {
    use opencode_integrations::mcp::McpProtocol;
    let (listener, address) = start_lifeline().await;
    let mut config = stdio_config("late", "late_discovery", None);
    config.env.insert(MOCK_LIFELINE_ENV.to_owned(), address);
    config.protocol = Some(McpProtocol::Auto);
    let budget = Duration::from_secs(120);
    let manager = McpManager::with_timeout(budget);
    let mut opening = tokio::spawn({
        let manager = manager.clone();
        async move { manager.connect(&config).await }
    });
    let (mut first, probe) = discovery_request(&listener, "server/discover").await;
    if matches!(case, DiscoveryCase::ExplicitRefusal) {
        let rejected = rpc_error(&probe["id"], -32601, "unknown method");
        first
            .write_all(format!("{rejected}\n").as_bytes())
            .await
            .unwrap();
    } else {
        elapse_discovery_budget(&mut first).await;
    }
    assert_lifeline_closed(first).await;
    let (mut legacy, request) = discovery_request(&listener, "initialize").await;
    let mut rejection = rpc_error(&request["id"], -32022, "Unsupported protocol version");
    rejection["error"]["data"] =
        json!({"supported":["2026-07-28"],"requested":request["params"]["protocolVersion"]});
    match case {
        DiscoveryCase::QuotedId => rejection["id"] = json!(request["id"].to_string()),
        DiscoveryCase::Mixed => rejection["result"] = json!({}),
        DiscoveryCase::OtherError => rejection["error"]["code"] = json!(-32603),
        _ => {}
    }
    legacy
        .write_all(format!("{rejection}\n").as_bytes())
        .await
        .unwrap();
    assert_lifeline_closed(legacy).await;
    let mut retry = None;
    if matches!(case, DiscoveryCase::Recover | DiscoveryCase::Stall) {
        let (mut third, request) = tokio::select! {
            next = discovery_request(&listener, "server/discover") => next,
            ended = &mut opening => panic!("missing modern retry: {ended:?}"),
        };
        if matches!(case, DiscoveryCase::Stall) {
            elapse_discovery_budget(&mut third).await;
        } else {
            let success = modern_reply(&request["id"], "server/discover", &request["params"]);
            third
                .write_all(format!("{success}\n").as_bytes())
                .await
                .unwrap();
        }
        retry = Some(third);
    }
    let result = tokio::time::timeout(SMALL_TIMEOUT, opening)
        .await
        .expect("connection exceeded its original startup budget")
        .unwrap();
    match case {
        DiscoveryCase::Recover => {
            assert_eq!(result.unwrap().tool_count, 1);
            let temp = TempDir::new().unwrap();
            let (ctx, _) = allowing_context(&temp);
            let ping = find_tool(&manager.tools(), "late_ping");
            assert_eq!(ping.execute(json!({}), &ctx).await.unwrap().content, "pong");
        }
        DiscoveryCase::Stall => {
            assert!(
                matches!(result, Err(McpError::StartupTimeout { timeout, .. }) if timeout == budget)
            );
        }
        _ => assert!(result.is_err()),
    }
    manager.shutdown().await;
    if let Some(child) = retry {
        assert_lifeline_closed(child).await;
    }
    // No fourth child on success or timeout, no third on rejection.
    assert!(
        tokio::time::timeout(Duration::from_millis(25), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn late_discovery_never_restarts_an_explicitly_pinned_server() {
    use opencode_integrations::mcp::McpProtocol;
    let (listener, address) = start_lifeline().await;
    let mut config = stdio_config("pinned", "late_discovery", None);
    config.env.insert(MOCK_LIFELINE_ENV.to_owned(), address);
    config.protocol = Some(McpProtocol::Modern);
    let manager = McpManager::with_timeout(Duration::from_secs(60));
    let opening = tokio::spawn({
        let manager = manager.clone();
        async move { manager.connect(&config).await }
    });
    let (mut child, _) = discovery_request(&listener, "server/discover").await;
    elapse_discovery_budget(&mut child).await;
    let result = tokio::time::timeout(SMALL_TIMEOUT, opening)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(McpError::StartupTimeout { .. })));
    manager.shutdown().await;
    assert_lifeline_closed(child).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(25), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn late_discovery_retries_only_a_missing_probe_and_preserves_the_startup_deadline() {
    check_late_discovery(DiscoveryCase::Recover).await;
    check_late_discovery(DiscoveryCase::Stall).await;
}

#[tokio::test]
async fn late_discovery_does_not_retry_invalid_unrelated_or_untimed_rejections() {
    for case in [
        DiscoveryCase::QuotedId,
        DiscoveryCase::Mixed,
        DiscoveryCase::OtherError,
        DiscoveryCase::ExplicitRefusal,
    ] {
        check_late_discovery(case).await;
    }
}

#[tokio::test]
async fn stateless_only_rejects_legacy_while_auto_negotiates_a_fresh_session() {
    use opencode_integrations::mcp::McpProtocol;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut config = stdio_config("strict", "normal", None);
    config.protocol = Some(McpProtocol::Modern);
    assert!(manager.connect(&config).await.is_err());
    config.protocol = Some(McpProtocol::Auto);
    let connected = manager.connect(&config).await.unwrap();
    assert!(connected.tool_count > 0);
    assert!(!manager.supports_events());
    manager.shutdown().await;
}

impl HttpMock {
    async fn stateless(rejected: Option<i64>) -> Self {
        Self::stateless_with_schema(rejected, None).await
    }

    async fn stateless_with_schema(rejected: Option<i64>, schema: Option<Value>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let shutdown = CancellationToken::new();
        let task = tokio::spawn({
            let requests = requests.clone();
            let shutdown = shutdown.clone();
            async move {
                loop {
                    let (mut stream, _) = tokio::select! {
                        _ = shutdown.cancelled() => break,
                        accepted = listener.accept() => accepted.unwrap(),
                    };
                    let Some(request) = read_http_request(&mut stream).await.unwrap() else {
                        continue;
                    };
                    let method = request.rpc_method().unwrap_or_default();
                    let id = &request.body["id"];
                    let result = match rejected {
                        Some(code) => rpc_error(id, code, "rejected"),
                        None => {
                            let mut response = modern_reply(id, method, &request.body["params"]);
                            if let ("tools/list", Some(schema)) = (method, &schema) {
                                response["result"]["tools"][0]["inputSchema"] = schema.clone();
                            }
                            response
                        }
                    };
                    // A bad server may send a legacy identifier even on a stateless reply.
                    // The client must neither reuse it nor DELETE it on shutdown.
                    requests.lock().unwrap().push(request);
                    let status = if rejected.is_some() { 400 } else { 200 };
                    write_http_response(
                        &mut stream,
                        status,
                        "Test",
                        &[
                            ("Content-Type", "application/json"),
                            ("Mcp-Session-Id", "never-reuse"),
                        ],
                        result.to_string().as_bytes(),
                    )
                    .await
                    .unwrap();
                }
            }
        });
        Self {
            addr,
            requests,
            shutdown,
            task,
        }
    }
}

#[tokio::test]
async fn stateless_http_matches_body_routing_encodes_headers_and_ignores_session_ids() {
    use opencode_integrations::mcp::McpProtocol;
    let mock = HttpMock::stateless(None).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut config = mock.config("current");
    config.protocol = Some(McpProtocol::Auto);
    for header in [
        "Mcp-Protocol-Version",
        "Mcp-Method",
        "Mcp-Name",
        "Mcp-Param-Unset",
        "Mcp-Session-Id",
    ] {
        config.headers.insert(header.into(), "ignored".into());
    }
    let connected = manager.connect(&config).await.unwrap();
    assert_eq!(connected.tool_count, 1);
    let tool = find_tool(&manager.tools(), "current_ping");
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    for value in [
        "Berlin",
        "trailing ",
        "大阪",
        "=?base64?literal?=",
        "line\r\nInjected: blocked",
    ] {
        let input = json!({"place":{"label":value},"count":-7,"omit":null});
        let output = tool.execute(input.clone(), &ctx).await.unwrap();
        assert_eq!(output.content, "pong");
        let sent = mock.recorded();
        let last = sent.last().unwrap();
        assert_eq!(last.body["params"]["arguments"], input);
        assert_eq!(last.header("mcp-name"), Some("ping"));
        assert_eq!(last.header("mcp-param-count"), Some("-7"));
        assert_eq!(last.header("mcp-param-omit"), None);
        assert_eq!(last.header("injected"), None);
        let expected = if value == "Berlin" {
            value.to_owned()
        } else {
            format!(
                "=?base64?{}?=",
                opencode_core::encode_base64(value.as_bytes())
            )
        };
        assert_eq!(last.header("mcp-param-place"), Some(expected.as_str()));
    }
    for invalid in [json!(9007199254740992_i64), json!(3.2), json!("1")] {
        assert!(tool.execute(json!({"count":invalid}), &ctx).await.is_err());
    }
    manager.shutdown().await;
    let requests = mock.recorded();
    assert_eq!(requests.len(), 7);
    assert_eq!(requests[0].rpc_method(), Some("server/discover"));
    assert_eq!(requests[1].rpc_method(), Some("tools/list"));
    for sent in &requests {
        assert_eq!(sent.method, "POST");
        assert_eq!(sent.header("mcp-method"), sent.rpc_method());
        assert_eq!(sent.header("mcp-protocol-version"), Some("2026-07-28"));
        assert_eq!(sent.header("authorization"), Some("Bearer test-token"));
        assert_eq!(sent.header("mcp-session-id"), None);
        assert_eq!(sent.header("mcp-param-unset"), None);
        if sent.rpc_method() != Some("tools/call") {
            assert_eq!(sent.header("mcp-name"), None);
        }
    }
    mock.stop().await;
}

#[tokio::test]
async fn stateless_http_negotiates_before_any_tool_and_never_downgrades_modern_errors() {
    use opencode_integrations::mcp::McpProtocol;
    for code in [-32022, -32020] {
        let mock = HttpMock::stateless(Some(code)).await;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        let mut config = mock.config("modern");
        config.protocol = Some(McpProtocol::Auto);
        assert!(
            matches!(manager.connect(&config).await,Err(McpError::Rpc{code: actual,..}) if actual == code)
        );
        assert_eq!(mock.recorded().len(), 1);
        mock.stop().await;
    }
    let mock = HttpMock::start(HttpMode::Json).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut config = mock.config("fallback");
    config.protocol = Some(McpProtocol::Auto);
    assert!(manager.connect(&config).await.unwrap().tool_count > 0);
    let calls = mock.recorded();
    assert_eq!(calls[0].rpc_method(), Some("server/discover"));
    assert_eq!(calls[1].rpc_method(), Some("initialize"));
    assert!(calls[1].header("mcp-method").is_none());
    assert!(calls[1].header("mcp-protocol-version").is_none());
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn discovery_bounds_http_responses_and_rejects_uncorrelated_modern_errors_without_fallback() {
    use opencode_integrations::mcp::McpProtocol;
    for (content_type, status, body, reason) in [
        (
            "application/json",
            400,
            rpc_error(&Value::Null, -32022, "unsupported version").to_string(),
            "mismatched request id",
        ),
        (
            "application/json",
            200,
            " ".repeat(1024 * 1024 + 1),
            "exceeded",
        ),
        (
            "text/event-stream",
            200,
            format!("data: {}", "x".repeat(1024 * 1024)),
            "exceeded",
        ),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://{}/mcp", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_http_request(&mut stream).await.unwrap().unwrap();
            assert_eq!(request.rpc_method(), Some("server/discover"));
            // Close the listener after this single handshake so an unexpected
            // second connection immediately fails the protocol-error assertion.
            drop(listener);
            let _ = write_http_response(
                &mut stream,
                status,
                "Fixture",
                &[("Content-Type", content_type)],
                body.as_bytes(),
            )
            .await;
        });
        let mut config = McpServerConfig::streamable_http("bounded", url);
        config.protocol = Some(McpProtocol::Auto);
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        let error = manager.connect(&config).await.unwrap_err();
        assert!(
            matches!(error, McpError::Protocol(_)) && error.to_string().contains(reason),
            "{error:?}"
        );
        server.await.unwrap();
        manager.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_stdio_exit_publishes_retirement_and_parks_the_namespace_until_reconnect() {
    let (listener, address) = start_lifeline().await;
    let mut config = stdio_config("demo.one", "live_idle_exit", None);
    config.env.insert(MOCK_LIFELINE_ENV.to_owned(), address);
    let (manager, info) = connected_manager(config, SMALL_TIMEOUT).await;
    let mut connection = accept_lifeline(listener).await;
    assert_eq!(info.namespace, "demo_one");
    let old_ping = find_tool(&manager.tools(), "demo_one_ping");
    manager
        .subscribe_resource("demo.one", "file:///demo.txt")
        .await
        .unwrap();
    assert_eq!(manager.subscriptions(None).len(), 1);
    assert_eq!(manager.prompts().len(), 1);
    assert_eq!(manager.instructions().len(), 1);
    let mut changes = manager.subscribe_changes();
    let previous = manager.catalog_generation();
    connection.write_all(&[1]).await.unwrap();
    let events = collect_catalog_changes(&mut changes, previous + 4).await;
    assert_eq!(events.len(), 4);
    assert!(events
        .iter()
        .all(|e| e.server == "demo.one" && e.uri.is_none() && e.subscription_id.is_none()));
    for kind in [
        McpCatalogChangeKind::Tools,
        McpCatalogChangeKind::Prompts,
        McpCatalogChangeKind::Resources,
        McpCatalogChangeKind::Subscriptions,
    ] {
        assert_eq!(events.iter().filter(|event| event.kind == kind).count(), 1);
    }
    assert_lifeline_closed(connection).await;
    assert!(manager.tools().is_empty() && manager.servers().is_empty());
    assert!(manager.instructions().is_empty() && manager.prompts().is_empty());
    assert!(manager.cached_resources(None).is_empty());
    assert!(manager.subscriptions(None).is_empty());
    assert!(!manager.disconnect("demo.one").await);
    let peer = manager
        .connect(&stdio_config("demo/one", "live", None))
        .await
        .unwrap();
    assert_eq!(peer.namespace, "demo_one_2");
    let restored = manager
        .connect(&stdio_config("demo.one", "live", None))
        .await
        .unwrap();
    assert_eq!(restored.namespace, info.namespace);
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    assert!(old_ping.execute(json!({}), &ctx).await.is_err());
    assert_eq!(
        find_tool(&manager.tools(), "demo_one_ping")
            .execute(json!({}), &ctx)
            .await
            .unwrap()
            .content,
        "pong"
    );
    assert_eq!(manager.servers().len(), 2);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stdio_eof_interrupts_pending_call_without_stealing_identically_named_peer() {
    let (manager, first) =
        connected_manager(stdio_config("peer", "live", None), SMALL_TIMEOUT).await;
    let second = manager
        .connect(&stdio_config("peer", "live_drop_call", None))
        .await
        .unwrap();
    assert_ne!(first.namespace, second.namespace);
    let mut changes = manager.subscribe_changes();
    let tool = find_tool(&manager.tools(), "peer_2_ping");
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let error = tokio::time::timeout(Duration::from_secs(3), tool.execute(json!({}), &ctx))
        .await
        .expect("pending call must not await the 30s request timeout")
        .unwrap_err();
    assert!(!matches!(error, ToolError::Timeout(_)));
    let events = collect_catalog_changes(&mut changes, 3).await;
    assert_eq!(events.len(), 3);
    assert_eq!(manager.servers(), [first]);
    assert_eq!(
        tool_names(&manager.tools()),
        BTreeSet::from(["peer_ping".to_owned()])
    );
    assert_eq!(manager.prompts().len(), 1);
    assert_eq!(
        find_tool(&manager.tools(), "peer_ping")
            .execute(json!({}), &ctx)
            .await
            .unwrap()
            .content,
        "pong"
    );
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_notification_targets_the_connected_client_even_for_duplicate_display_names() {
    let (manager, first) =
        connected_manager(stdio_config("peer", "live", None), SMALL_TIMEOUT).await;
    let second = manager
        .connect(&stdio_config("peer", "live", None))
        .await
        .unwrap();
    let mut changes = manager.subscribe_changes();
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let ping = find_tool(&manager.tools(), "peer_2_ping");
    ping.execute(json!({}), &ctx).await.unwrap();
    wait_for_catalog_change(&mut changes, "duplicate-name refresh", |change| {
        change.kind == McpCatalogChangeKind::Resources
    })
    .await;
    let servers = manager.servers();
    assert_eq!(
        servers
            .iter()
            .find(|server| server.namespace == first.namespace),
        Some(&first)
    );
    let refreshed = servers
        .iter()
        .find(|server| server.namespace == second.namespace)
        .unwrap();
    assert_eq!(
        (
            refreshed.tool_count,
            refreshed.prompt_count,
            refreshed.resource_count
        ),
        (2, 2, 2)
    );
    let names = tool_names(&manager.tools());
    assert!(names.contains("peer_2_pong") && !names.contains("peer_pong"));
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_signature_malformed_refresh_retires_the_old_binding_without_a_get() {
    let mock = HttpMock::start(HttpMode::LivePromptSignature).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&mock.config("demo")).await.unwrap();
    let (connection, review) = manager
        .bound_prompts()
        .into_iter()
        .find(|(_, prompt)| prompt.name == "review")
        .unwrap();
    assert_eq!(review.argument_hint(), "[topic]");
    let mut changes = manager.subscribe_changes();
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    let echo = find_tool(&manager.tools(), "demo_echo");
    assert_eq!(
        echo.execute(json!({"text":"refresh"}), &ctx)
            .await
            .unwrap()
            .content,
        "echo[http]: refresh"
    );
    wait_for_catalog_change(&mut changes, "prompt refresh", |change| {
        change.kind == McpCatalogChangeKind::Prompts
    })
    .await;
    let args = BTreeMap::from([("topic".to_owned(), "PRIVATE_PROMPT_ARGUMENT".to_owned())]);
    let stale = manager
        .get_prompt_if_current(&review, connection, &args)
        .await;
    assert!(!mock
        .recorded()
        .iter()
        .any(|request| request.rpc_method() == Some("prompts/get")));
    let error = stale.unwrap_err().to_string();
    assert!(
        error.contains("selected prompt changed") && !error.contains("PRIVATE_PROMPT_ARGUMENT")
    );
    let bound = manager.bound_prompts();
    assert_eq!(bound.len(), 2);
    for name in ["sibling", "fresh"] {
        assert!(bound
            .iter()
            .any(|(id, prompt)| *id == connection && prompt.name == name));
    }
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_prompt_rejects_reconnected_client_and_changed_or_invalid_arguments_before_dispatch()
{
    let first = HttpMock::start(HttpMode::Extras).await;
    let second = HttpMock::start(HttpMode::Extras).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&first.config("demo")).await.unwrap();
    let bound = manager.bound_prompts();
    assert_eq!(
        bound
            .iter()
            .map(|(_, info)| info.clone())
            .collect::<Vec<_>>(),
        manager.prompts()
    );
    let (id, review) = bound
        .into_iter()
        .find(|(_, prompt)| prompt.command == "demo:review")
        .unwrap();
    let args = BTreeMap::from([("topic".to_owned(), "private_argument".to_owned())]);
    let gets = |mock: &HttpMock| {
        mock.recorded()
            .iter()
            .filter(|request| request.rpc_method() == Some("prompts/get"))
            .count()
    };

    for change in [
        "command",
        "argument order",
        "required",
        "name",
        "description",
    ] {
        let mut changed = review.clone();
        match change {
            "command" => changed.command.push_str("_2"),
            "argument order" => changed.arguments.swap(0, 1),
            "required" => changed.arguments[0].required = false,
            "name" => changed.name = "ping".into(),
            "description" => changed.description = None,
            _ => unreachable!(),
        }
        let error = manager
            .get_prompt_if_current(&changed, id, &args)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("private_argument"));
    }
    assert!(matches!(
        manager
            .get_prompt_if_current(&review, id, &BTreeMap::new())
            .await,
        Err(McpError::InvalidPromptArguments { .. })
    ));
    assert_eq!(gets(&first), 0);
    assert!(manager.disconnect("demo").await);
    assert!(manager
        .get_prompt_if_current(&review, id, &args)
        .await
        .is_err());
    manager.connect(&second.config("demo")).await.unwrap();
    let (new_id, current) = manager
        .bound_prompts()
        .into_iter()
        .find(|(_, info)| info == &review)
        .unwrap();
    assert_ne!(id, new_id);
    assert!(manager
        .get_prompt_if_current(&review, id, &args)
        .await
        .is_err());
    assert_eq!(gets(&first), 0);
    assert_eq!(gets(&second), 0);
    let result = manager
        .get_prompt_if_current(&current, new_id, &args)
        .await
        .unwrap();
    assert!(result.text.contains("private_argument"));
    assert_eq!(gets(&second), 1);
    manager.shutdown().await;
    first.stop().await;
    second.stop().await;
}

#[tokio::test]
async fn bound_prompt_inflight_rechecks_the_reviewed_alias_after_a_remote_answer() {
    for (server, stale) in [("unrelated", false), ("demo.one", true)] {
        let gate = Arc::new(PromptGate::default());
        let first = HttpMock::start_with_gate(HttpMode::Extras, Some(Arc::clone(&gate))).await;
        let second = HttpMock::start(HttpMode::Extras).await;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT);
        manager.connect(&first.config("demo/one")).await.unwrap();
        let (id, reviewed) = manager
            .bound_prompts()
            .into_iter()
            .find(|(_, p)| p.command == "demo_one:review")
            .unwrap();
        let args = BTreeMap::from([("topic".to_owned(), "INFLIGHT_PRIVATE".to_owned())]);
        let request = manager.get_prompt_if_current(&reviewed, id, &args);
        tokio::pin!(request);
        tokio::select! {
            () = gate.arrived.notified() => {},
            early = &mut request => panic!("prompts/get was not gated: {early:?}"),
        }

        // The server has received the arguments, but has not sent its reply.
        // A catalog change must be possible during this interval.
        manager.connect(&second.config(server)).await.unwrap();
        let selected = manager
            .bound_prompts()
            .into_iter()
            .find(|(_, p)| p.command == reviewed.command)
            .unwrap();
        assert_eq!(selected.0 != id, stale);
        gate.release.notify_one();
        let result = request.await;
        if stale {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("the selected prompt changed"));
            assert!(!error.contains("INFLIGHT_PRIVATE"));
        } else {
            assert!(result.unwrap().text.contains("INFLIGHT_PRIVATE"));
        }
        assert_eq!(
            first
                .recorded()
                .iter()
                .filter(|r| r.rpc_method() == Some("prompts/get"))
                .count(),
            1
        );
        assert!(!second
            .recorded()
            .iter()
            .any(|r| r.rpc_method() == Some("prompts/get")));
        manager.shutdown().await;
        first.stop().await;
        second.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_prompt_collision_reassignment_requires_the_exact_current_command_and_client() {
    let first = HttpMock::start(HttpMode::Extras).await;
    let second = HttpMock::start(HttpMode::Extras).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&first.config("demo/one")).await.unwrap();
    let (id, old) = manager
        .bound_prompts()
        .into_iter()
        .find(|(_, p)| p.command == "demo_one:review")
        .unwrap();
    manager.connect(&second.config("demo.one")).await.unwrap();
    let bound = manager.bound_prompts();
    let (other_id, other) = bound
        .iter()
        .find(|(_, p)| p.command == old.command)
        .unwrap();
    let (same_id, renamed) = bound
        .iter()
        .find(|(_, p)| p.command == "demo_one:review_2")
        .unwrap();
    assert_eq!(*same_id, id);
    assert_ne!(*other_id, id);
    assert_eq!(other.server, "demo.one");
    assert_eq!(renamed.server, "demo/one");
    let args = BTreeMap::from([("topic".to_owned(), "reviewed".to_owned())]);
    assert!(manager
        .get_prompt_if_current(&old, id, &args)
        .await
        .is_err());
    assert!(manager
        .get_prompt_if_current(other, id, &args)
        .await
        .is_err());
    assert!(manager
        .get_prompt_if_current(renamed, *other_id, &args)
        .await
        .is_err());
    for mock in [&first, &second] {
        assert!(!mock
            .recorded()
            .iter()
            .any(|request| request.rpc_method() == Some("prompts/get")));
    }
    let result = manager
        .get_prompt_if_current(renamed, id, &args)
        .await
        .unwrap();
    assert!(result.text.contains("reviewed"));
    assert_eq!(
        first
            .recorded()
            .iter()
            .filter(|req| req.rpc_method() == Some("prompts/get"))
            .count(),
        1
    );
    assert!(!second
        .recorded()
        .iter()
        .any(|request| request.rpc_method() == Some("prompts/get")));
    manager.shutdown().await;
    first.stop().await;
    second.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bound_prompt_duplicate_display_names_are_resolved_by_client_id() {
    let first = HttpMock::start(HttpMode::Extras).await;
    let second = HttpMock::start(HttpMode::Extras).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    manager.connect(&first.config("example")).await.unwrap();
    manager.connect(&second.config("example")).await.unwrap();
    let rows = manager.bound_prompts();
    let (id, review) = rows
        .iter()
        .find(|(_, p)| p.command == "example:review_2")
        .unwrap();
    let args = BTreeMap::from([("topic".to_owned(), "second only".to_owned())]);
    manager
        .get_prompt_if_current(review, *id, &args)
        .await
        .unwrap();
    assert!(!first
        .recorded()
        .iter()
        .any(|request| request.rpc_method() == Some("prompts/get")));
    assert_eq!(
        second
            .recorded()
            .iter()
            .filter(|request| request.rpc_method() == Some("prompts/get"))
            .count(),
        1
    );
    manager.shutdown().await;
    first.stop().await;
    second.stop().await;
}

#[tokio::test]
async fn replacement_sessions_must_readvertise_resources_for_new_app_calls() {
    for mode in [
        HttpMode::SessionExpiredRead,
        HttpMode::SessionDropsResources,
    ] {
        let mock = HttpMock::start(mode).await;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT).with_app_views(true);
        connected_info(manager.connect_all(&[mock.config("remote")]).await);
        let temp = TempDir::new().unwrap();
        let (mut ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "remote_echo");
        echo.execute(json!({"text":"before"}), &ctx).await.unwrap();
        let first = manager.app_views(ctx.session_id).remove(0);
        assert!(manager.read_app_view(&first).await.is_err());
        assert!(manager.app_view_target(&first).is_none());
        ctx.message_id = Uuid::new_v4();
        let output = echo.execute(json!({"text":"after"}), &ctx).await.unwrap();
        assert!(output.content.contains("after"));
        let links = manager.app_views(ctx.session_id);
        if mode == HttpMode::SessionExpiredRead {
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].message_id, ctx.message_id);
        } else {
            assert!(links.is_empty());
        }
        assert_eq!(
            mock.recorded()
                .iter()
                .filter(|r| r.rpc_method() == Some("resources/read"))
                .count(),
            1
        );
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn app_view_cannot_cross_http_session_reinitialization_even_with_reused_id() {
    for direct in [true, false] {
        let mock = HttpMock::start(HttpMode::SessionExpiredRead).await;
        let manager = McpManager::with_timeout(SMALL_TIMEOUT).with_app_views(true);
        connected_info(manager.connect_all(&[mock.config("remote")]).await);
        let temp = TempDir::new().unwrap();
        let (ctx, _) = allowing_context(&temp);
        let echo = find_tool(&manager.tools(), "remote_echo");
        echo.execute(json!({"text":"local"}), &ctx).await.unwrap();
        let link = manager.app_views(ctx.session_id).remove(0);
        assert!(manager.app_view_target(&link).is_some());
        if direct {
            assert!(manager.read_app_view(&link).await.is_err());
        } else {
            manager
                .read_resource("remote", "file:///notes.md")
                .await
                .unwrap();
        }
        assert!(manager.app_views(ctx.session_id).is_empty());
        assert!(manager.app_view_target(&link).is_none());
        assert!(manager.read_app_view(&link).await.is_err());
        let log = mock.recorded();
        assert_eq!(
            log.iter()
                .filter(|r| r.rpc_method() == Some("initialize"))
                .count(),
            2
        );
        assert_eq!(
            log.iter()
                .filter(|r| r.rpc_method() == Some("resources/read"))
                .count(),
            if direct { 1 } else { 2 }
        );
        manager.shutdown().await;
    }
}

// Fail only the selected method. A retry anywhere else is observable.
fn startup_manager() -> (TempDir, McpManager) {
    let tmp = TempDir::new().unwrap();
    let store = opencode_integrations::mcp::OAuthTokenStore::new(tmp.path().join("credentials"));
    (
        tmp,
        McpManager::with_timeout(SMALL_TIMEOUT).with_oauth_store(store),
    )
}

async fn startup_http(
    method: &'static str,
    responses: Vec<(u16, Option<&'static str>)>,
) -> HttpMock {
    startup_http_headers(method, responses, &[]).await
}

async fn startup_http_headers(
    method: &'static str,
    responses: Vec<(u16, Option<&'static str>)>,
    extra: &[(&'static str, &'static str)],
) -> HttpMock {
    let extra = extra.to_owned();
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let shutdown = CancellationToken::new();
    let task = tokio::spawn({
        let requests = requests.clone();
        let shutdown = shutdown.clone();
        let mut responses = responses.into_iter();
        async move {
            loop {
                let (mut socket, _) = tokio::select! {
                    _=shutdown.cancelled()=>break,
                    stream=listener.accept()=>stream.unwrap(),
                };
                let Some(request) = read_http_request(&mut socket).await.unwrap() else {
                    continue;
                };
                let what = request.rpc_method().unwrap_or_default().to_owned();
                let id = request.body["id"].clone();
                let params = request.body["params"].clone();
                requests.lock().unwrap().push(request);
                if what == method {
                    if let Some((status, after)) = responses.next() {
                        let mut headers = vec![("Content-Type", "text/plain")];
                        headers.extend_from_slice(&extra);
                        if let Some(value) = after {
                            headers.push(("Retry-After", value));
                        }
                        let _ = write_http_response(
                            &mut socket,
                            status,
                            "Unready",
                            &headers,
                            b"not ready",
                        )
                        .await;
                        continue;
                    }
                }
                if what == "notifications/initialized" {
                    write_http_response(&mut socket, 202, "Accepted", &[], &[])
                        .await
                        .unwrap();
                    continue;
                }
                let response = match what.as_str() {
                    "initialize" => rpc_result(
                        &id,
                        json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
                    ),
                    "tools/list" if params["_meta"].is_null() => {
                        rpc_result(&id, json!({"tools":[]}))
                    }
                    _ => modern_reply(&id, &what, &params),
                };
                write_http_response(
                    &mut socket,
                    200,
                    "OK",
                    &[("Content-Type", "application/json")],
                    response.to_string().as_bytes(),
                )
                .await
                .unwrap();
            }
        }
    });
    HttpMock {
        addr,
        requests,
        shutdown,
        task,
    }
}

#[tokio::test]
async fn http_startup_recovers_before_discovery_without_duplicating_a_session() {
    use opencode_integrations::mcp::McpProtocol;
    for (protocol, method) in [
        (McpProtocol::Legacy, "initialize"),
        (McpProtocol::Modern, "server/discover"),
    ] {
        let mock = startup_http(method, vec![(503, None), (429, Some("0"))]).await;
        let mut config = mock.config("restart");
        config.protocol = Some(protocol);
        let (_tmp, manager) = startup_manager();
        manager.connect(&config).await.unwrap();
        let requests = mock.recorded();
        let probes: Vec<_> = requests
            .iter()
            .filter(|r| r.rpc_method() == Some(method))
            .collect();
        assert_eq!(probes.len(), 3);
        for req in probes {
            assert_eq!(req.body, requests[0].body);
            assert_eq!(req.header("authorization"), Some("Bearer test-token"));
            assert_eq!(req.header("mcp-session-id"), None);
        }
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some("tools/list"))
                .count(),
            1
        );
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.rpc_method() == Some("notifications/initialized"))
                .count(),
            usize::from(method == "initialize")
        );
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn http_startup_retries_only_transient_probes_and_honors_server_limits() {
    use opencode_integrations::mcp::McpProtocol;
    for (method, status, after, count) in [
        ("initialize", 408, None, 3),
        ("initialize", 500, None, 3),
        ("initialize", 501, None, 1),
        ("initialize", 401, None, 1),
        ("initialize", 403, None, 1),
        ("initialize", 400, None, 1),
        ("initialize", 429, Some("120"), 1),
        ("initialize", 503, Some("invalid"), 1),
        ("notifications/initialized", 503, None, 1),
        ("tools/list", 502, None, 1),
    ] {
        let mock = startup_http(method, vec![(status, after); 5]).await;
        let mut config = mock.config("limited");
        config.protocol = Some(McpProtocol::Legacy);
        config.oauth = Some(opencode_integrations::mcp::McpOAuthSetting::Enabled(false));
        let (_tmp, manager) = startup_manager();
        let err = manager.connect(&config).await.unwrap_err().to_string();
        assert!(
            err.contains(&format!("HTTP {status}")) && !err.contains("test-token"),
            "{method}: {err}"
        );
        assert_eq!(
            mock.recorded()
                .iter()
                .filter(|r| r.rpc_method() == Some(method))
                .count(),
            count,
            "{method} {status}"
        );
        assert!(manager.servers().is_empty());
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn http_startup_auto_respects_probe_vetoes_across_protocols() {
    use opencode_integrations::mcp::{McpOAuthSetting, McpProtocol};
    for (status, after, extra) in [
        (500, Some("120"), vec![]),
        (405, Some("invalid"), vec![]),
        (400, None, vec![("Mcp-Session-Id", "private-session")]),
        (404, None, vec![("WWW-Authenticate", "Bearer")]),
        (500, None, vec![("X-Should-Retry", "false")]),
        (503, None, vec![("X-Should-Retry", "false")]),
        (408, Some("60"), vec![]),
        (429, Some("60"), vec![]),
    ] {
        let mock = startup_http_headers("server/discover", vec![(status, after)], &extra).await;
        let mut config = mock.config("limited");
        config.protocol = Some(McpProtocol::Auto);
        config.oauth = Some(McpOAuthSetting::Enabled(false));
        let (_tmp, manager) = startup_manager();
        let error = manager.connect(&config).await.unwrap_err().to_string();
        assert!(error.contains(&format!("HTTP {status}")), "{error}");
        assert!(!error.contains("private-session") && !error.contains("test-token"));
        assert!(manager.servers().is_empty());
        assert_eq!(mock.recorded().len(), 1, "{status} {after:?} {extra:?}");
        manager.shutdown().await;
        mock.stop().await;
    }
}

#[tokio::test]
async fn http_startup_auto_cannot_bypass_a_wait_by_switching_protocols() {
    use opencode_integrations::mcp::McpProtocol;
    let mock = startup_http("server/discover", vec![(429, Some("1"))]).await;
    let mut config = mock.config("limited");
    config.protocol = Some(McpProtocol::Auto);
    // The server's one-second wait crosses the half-budget auto probe
    // deadline, but a second discovery fits in the full startup budget.
    let manager = McpManager::with_timeout(Duration::from_millis(1800));
    manager.connect(&config).await.unwrap();
    let calls = mock.recorded();
    assert_eq!(
        calls
            .iter()
            .filter(|r| r.rpc_method() == Some("server/discover"))
            .count(),
        2
    );
    assert!(calls.iter().all(|r| r.rpc_method() != Some("initialize")));
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_startup_auto_can_fall_back_when_discovery_is_not_implemented() {
    use opencode_integrations::mcp::McpProtocol;
    let mock = startup_http("server/discover", vec![(501, None)]).await;
    let mut config = mock.config("legacy");
    config.protocol = Some(McpProtocol::Auto);
    let (_tmp, manager) = startup_manager();
    manager.connect(&config).await.unwrap();
    let calls = mock.recorded();
    assert_eq!(calls[0].rpc_method(), Some("server/discover"));
    assert_eq!(calls[1].rpc_method(), Some("initialize"));
    assert!(calls[1].header("mcp-method").is_none());
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_startup_requires_authentication_without_retry_on_unauthorized() {
    use opencode_integrations::mcp::{McpAuthState, McpError};
    let mock = startup_http("initialize", vec![(401, None)]).await;
    let (_dir, manager) = startup_manager();
    let err = manager.connect(&mock.config("private")).await.unwrap_err();
    assert!(matches!(err, McpError::AuthRequired { .. }));
    assert_eq!(
        manager.auth_status("private").state,
        McpAuthState::NeedsAuth
    );
    assert!(!err.to_string().contains("test-token"));
    assert_eq!(mock.recorded().len(), 1);
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_startup_cancelling_backoff_does_not_leave_a_reconnect_task() {
    let mock = startup_http("initialize", vec![(503, Some("1")); 5]).await;
    let (_tmp, manager) = startup_manager();
    let config = mock.config("cancel");
    let mut attempt = Box::pin(manager.connect(&config));
    tokio::select! {
        result=&mut attempt=>panic!("startup must wait for retry: {result:?}"),
        _=async{
            while mock.recorded().is_empty(){tokio::time::sleep(Duration::from_millis(5)).await;}
            tokio::time::sleep(Duration::from_millis(40)).await;
        }=>(),
    }
    drop(attempt);
    let available = HttpMock::stateless(None).await;
    let mut retry = available.config("cancel");
    retry.protocol = Some(opencode_integrations::mcp::McpProtocol::Modern);
    let ready = manager.connect(&retry).await.unwrap();
    assert_eq!(ready.namespace, "cancel");
    assert_eq!(mock.recorded().len(), 1);
    manager.shutdown().await;
    available.stop().await;
    mock.stop().await;
}

#[tokio::test]
async fn http_startup_shutdown_cancels_pending_discovery_without_losing_the_new_owner() {
    let mock = startup_http("initialize", vec![(503, Some("1"))]).await;
    let (_tmp, manager) = startup_manager();
    let config = mock.config("original");
    let mut attempt = Box::pin(manager.connect(&config));
    tokio::select! {
        result=&mut attempt=>panic!("expected pending discovery: {result:?}"),
        _=async{
            while mock.recorded().is_empty(){tokio::time::sleep(Duration::from_millis(5)).await;}
        }=>(),
    }
    manager.shutdown().await;
    let second = HttpMock::stateless(None).await;
    let mut replacement = second.config("original");
    replacement.protocol = Some(opencode_integrations::mcp::McpProtocol::Modern);
    let current = manager.connect(&replacement).await.unwrap();
    assert_eq!(current.namespace, "original");
    assert!(matches!(
        attempt.await,
        Err(opencode_integrations::mcp::McpError::TransportClosed { .. })
    ));
    assert_eq!(manager.servers().len(), 1);
    assert_eq!(mock.recorded().len(), 1);
    manager.shutdown().await;
    second.stop().await;
    manager.shutdown().await;
    mock.stop().await;
}

#[tokio::test]
async fn restricted_prompt_messages_cannot_become_submissions() {
    let (manager, _) = connected_manager(extras_config("demo", "extras"), SMALL_TIMEOUT).await;
    let args = |topic: &str| BTreeMap::from([("topic".to_owned(), topic.to_owned())]);
    let denied = manager
        .get_prompt("demo", "review", &args("hidden-prompt"))
        .await
        .unwrap_err();
    assert!(!denied.to_string().contains("private"));
    let result = manager
        .get_prompt("demo", "review", &args("mixed-prompt"))
        .await
        .unwrap();
    assert_eq!(result.messages.len(), 1);
    assert!(result.truncated);
    assert!(result.submission_text().contains("Assistant: public"));
    assert!(!format!("{result:?}").contains("private"));
    assert!(!result.submission_text().contains("private"));
    manager.shutdown().await;
}

#[tokio::test]
async fn modern_http_uses_only_schema_annotations_ignoring_example_and_default_data() {
    use opencode_integrations::mcp::McpProtocol;
    let schema = json!({
        "type":"object",
        "properties":{
            "route":{"type":"object",
                "default":{"x-mcp-header":"not an annotation","city":"private example"},
                "properties":{
                    "city":{"type":"string","x-mcp-header":"City"},
                    "x-mcp-header":{"type":"string"}
                }},
            "settings":{"type":"object","examples":[{"x-mcp-header":"City"}]}
        },
        "examples":[{"route":{"city":"test city","x-mcp-header":"ignore"}}]
    });
    let mock = HttpMock::stateless_with_schema(None, Some(schema.clone())).await;
    let manager = McpManager::with_timeout(SMALL_TIMEOUT);
    let mut config = mock.config("examples");
    config.protocol = Some(McpProtocol::Modern);
    let connected = manager.connect(&config).await.unwrap();
    assert_eq!(connected.tool_count, 1);
    let tool = find_tool(&manager.tools(), "examples_ping");
    assert_eq!(tool.definition().parameters, schema);
    let temp = TempDir::new().unwrap();
    let (ctx, _) = allowing_context(&temp);
    for city in [None, Some("Hanoi")] {
        let mut input = json!({"settings":{"x-mcp-header":"City"}});
        if let Some(city) = city {
            input["route"] = json!({"x-mcp-header":"Injected","city":city});
        }
        assert_eq!(
            tool.execute(input.clone(), &ctx).await.unwrap().content,
            "pong"
        );
        let sent = mock.recorded();
        let last = sent.last().unwrap();
        assert_eq!(last.body["params"]["arguments"], input);
        assert_eq!(last.header("mcp-param-city"), city);
        assert_eq!(last.header("mcp-param-injected"), None);
    }
    manager.shutdown().await;
}
