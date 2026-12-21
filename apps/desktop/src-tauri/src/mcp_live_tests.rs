//! Desktop MCP live catalog tests (T87).
//!
//! A real stdio MCP server (this same test binary re-executed, like the T57
//! TUI tests) starts with a one-item catalog. When the test writes a trigger
//! file the server writes a shared "changed" state file and pushes
//! `notifications/tools/list_changed`, `notifications/prompts/list_changed`
//! and `notifications/resources/list_changed` to the connected display
//! runtime; later connections (the next turn's runtime) read the changed
//! state and serve the grown catalog.
//!
//! The test proves the full desktop loop without restarting the app:
//! `get_composer_menu` gains the new MCP prompt, the Settings overview counts
//! grow, the `mcp-catalog-changed` event fires (main-webview sink), and the
//! next turn's provider request advertises the new MCP tool.

use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use opencode_core::event::AgentEvent;
use serde_json::{json, Value};

use crate::bridge::EventSink;
use crate::mcp_auth::{
    McpAuthChangedEvent, McpAuthEventSink, McpCatalogChangedEvent, McpCatalogEventKind,
};
use crate::tests::{text_turn, wait_until_idle, MockProvider, ScriptedTurn, WorkspaceFixture};
use crate::AppRuntime;

const LIVE_MODE_ENV: &str = "TRUONGCODE_DESKTOP_MCP_LIVE_MODE";
const LIVE_STATE_ENV: &str = "TRUONGCODE_DESKTOP_MCP_LIVE_STATE";
const LIVE_TRIGGER_ENV: &str = "TRUONGCODE_DESKTOP_MCP_LIVE_TRIGGER";
const LIVE_LOG_ENV: &str = "TRUONGCODE_DESKTOP_MCP_LIVE_LOG";
const ENTRY_TEST: &str = "desktop_mcp_live_stdio_entrypoint";

const WAIT: Duration = Duration::from_secs(15);

// ---------------------------------------------------------------------------
// Stdio mock server (re-executed test binary)
// ---------------------------------------------------------------------------

/// When `TRUONGCODE_DESKTOP_MCP_LIVE_MODE` is set this test becomes a newline-delimited
/// JSON-RPC MCP server; otherwise it is a no-op passing test.
#[test]
fn desktop_mcp_live_stdio_entrypoint() {
    if std::env::var(LIVE_MODE_ENV).as_deref() != Ok("1") {
        return;
    }
    run_live_mock_stdio();
    std::process::exit(0);
}

fn live_state_changed() -> bool {
    std::env::var(LIVE_STATE_ENV)
        .ok()
        .is_some_and(|path| Path::new(&path).exists())
}

fn live_tool(name: &str, description: &str) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": {} },
    })
}

fn live_response(method: &str, params: &Value, changed: bool) -> Value {
    match method {
        "tools/list" => {
            let mut tools = vec![live_tool("ping", "Ping the live mock server.")];
            if changed {
                tools.push(live_tool("pong", "Tool added after tools/list_changed."));
            }
            json!({ "tools": tools })
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            match name {
                "ping" => {
                    json!({ "content": [{ "type": "text", "text": "pong" }], "isError": false })
                }
                "pong" => {
                    json!({ "content": [{ "type": "text", "text": "live pong" }], "isError": false })
                }
                other => {
                    json!({ "error": { "code": -32602, "message": format!("unknown tool: {other}") } })
                }
            }
        }
        "prompts/list" => {
            let mut prompts = vec![json!({
                "name": "review",
                "description": "Review with the live mock server",
                "arguments": [{ "name": "topic", "required": false }],
            })];
            if changed {
                prompts.push(json!({
                    "name": "summary",
                    "description": "Prompt added after prompts/list_changed",
                    "arguments": [],
                }));
            }
            json!({ "prompts": prompts })
        }
        "resources/list" => {
            let mut resources = vec![json!({
                "uri": "file:///demo.txt",
                "name": "demo",
                "mimeType": "text/plain",
            })];
            if changed {
                resources.push(json!({
                    "uri": "file:///live.txt",
                    "name": "live",
                    "mimeType": "text/plain",
                }));
            }
            json!({ "resources": resources })
        }
        "resources/templates/list" => json!({ "resourceTemplates": [] }),
        "resources/read" => json!({
            "contents": [{ "uri": "file:///demo.txt", "mimeType": "text/plain", "text": "demo body" }]
        }),
        other => {
            json!({ "error": { "code": -32601, "message": format!("unknown method: {other}") } })
        }
    }
}

fn run_live_mock_stdio() {
    // Spawn accounting: one line per child process, appended before serving. Used by the test to
    // prove the display runtime is not reconnected/restarted when the catalog changes.
    if let Ok(log) = std::env::var(LIVE_LOG_ENV) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .expect("open live mock spawn log");
        let _ = writeln!(file, "spawn");
    }
    let out = Arc::new(Mutex::new(std::io::stdout()));
    // If the state was already flipped by an earlier connection, serve the grown catalog; else
    // watch for the trigger file in the background and push the three list_changed notifications.
    if !live_state_changed() {
        if let (Ok(state_path), Ok(trigger_path)) = (
            std::env::var(LIVE_STATE_ENV),
            std::env::var(LIVE_TRIGGER_ENV),
        ) {
            let out = Arc::clone(&out);
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(30);
                while !Path::new(&trigger_path).exists() {
                    if Instant::now() > deadline {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                let _ = std::fs::write(&state_path, "changed");
                let mut guard = out.lock().unwrap_or_else(PoisonError::into_inner);
                for method in [
                    "notifications/tools/list_changed",
                    "notifications/prompts/list_changed",
                    "notifications/resources/list_changed",
                ] {
                    let _ = writeln!(guard, "{}", json!({ "jsonrpc": "2.0", "method": method }));
                }
                let _ = guard.flush();
            });
        }
    }
    let stdin = std::io::stdin();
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
        // Notifications (`notifications/initialized`) have no `id` and need no response.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let changed = live_state_changed();
        if method == "prompts/get" && params["name"] == "summary" {
            // Simulate an unexpected EOF after a successful catalog refresh.
            break;
        }
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {}, "prompts": {}, "resources": {} },
                "serverInfo": { "name": "desktop-live-mock", "version": "0.1.0" },
                "instructions": "Desktop live mock server instructions.",
            }),
            _ => live_response(method, &params, changed),
        };
        let reply = if result.get("error").is_some() {
            json!({ "jsonrpc": "2.0", "id": id, "error": result["error"] })
        } else {
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        };
        let mut guard = out.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writeln!(guard, "{reply}");
        let _ = guard.flush();
    }
}

// ---------------------------------------------------------------------------
// Recording sinks + test helpers
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingMcpSink {
    catalog: Mutex<Vec<McpCatalogChangedEvent>>,
    auth: Mutex<Vec<McpAuthChangedEvent>>,
}

impl RecordingMcpSink {
    fn catalog(&self) -> Vec<McpCatalogChangedEvent> {
        self.catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn wait_for_catalog(
        &self,
        what: &str,
        predicate: impl Fn(&McpCatalogChangedEvent) -> bool,
        timeout: Duration,
    ) -> McpCatalogChangedEvent {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(found) = self
                .catalog
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|event| predicate(event))
                .cloned()
            {
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; saw {:?}",
                self.catalog()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl McpAuthEventSink for RecordingMcpSink {
    fn changed(&self, event: &McpAuthChangedEvent) {
        self.auth
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
    }

    fn catalog_changed(&self, event: &McpCatalogChangedEvent) {
        self.catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
    }
}

struct NoopSink;

impl EventSink for NoopSink {
    fn emit(&self, _event: &AgentEvent) {}
}

fn escape_toml(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn spawn_count(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .map(|text| text.lines().filter(|line| *line == "spawn").count())
        .unwrap_or(0)
}

/// Tool names advertised by one recorded provider request body (empty for title generation).
fn request_tool_names(body: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    value
        .get("tools")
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

fn composer_prompt_names(menu: &crate::dto::ComposerMenu) -> Vec<String> {
    let mut names: Vec<String> = menu
        .mcp_prompts
        .iter()
        .map(|prompt| prompt.name.clone())
        .collect();
    names.sort();
    names
}

fn mcp_row<'a>(
    overview: &'a crate::dto::SettingsOverview,
    name: &str,
) -> &'a crate::dto::McpServerSettingDto {
    overview
        .mcp_servers
        .iter()
        .find(|row| row.name == name)
        .unwrap_or_else(|| panic!("missing MCP row `{name}`"))
}

// ---------------------------------------------------------------------------
// Test
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_catalog_notifications_refresh_display_menu_overview_and_next_turn_tools() {
    let provider =
        MockProvider::start(vec![ScriptedTurn::new(text_turn("live catalog turn done"))]).await;
    let fixture = WorkspaceFixture::new(&provider.base_url);
    let state_path: PathBuf = fixture.paths().data_dir.join("mcp-live-state");
    let trigger_path: PathBuf = fixture.paths().data_dir.join("mcp-live-trigger");
    let log_path: PathBuf = fixture.paths().data_dir.join("mcp-live-spawn.log");
    std::fs::create_dir_all(
        fixture
            .paths()
            .global_config
            .parent()
            .expect("global config parent"),
    )
    .expect("create global config dir");
    let executable = std::env::current_exe().expect("current test executable");
    let global_config = format!(
        "default_model = \"test-model\"\n\n\
         [permissions]\n\
         read = \"allow\"\n\
         edit = \"allow\"\n\
         glob = \"allow\"\n\
         grep = \"allow\"\n\
         shell = \"allow\"\n\
         webfetch = \"allow\"\n\
         subagent = \"allow\"\n\
         mcp = \"allow\"\n\n\
         [mcp.servers.live]\n\
         transport = \"stdio\"\n\
         command = \"{}\"\n\
         args = [\"{ENTRY_TEST}\", \"--nocapture\", \"--format\", \"terse\", \"--test-threads=1\"]\n\n\
         [mcp.servers.live.env]\n\
         {LIVE_MODE_ENV} = \"1\"\n\
         {LIVE_STATE_ENV} = \"{}\"\n\
         {LIVE_TRIGGER_ENV} = \"{}\"\n\
         {LIVE_LOG_ENV} = \"{}\"\n",
        escape_toml(&executable.display().to_string()),
        escape_toml(&state_path.display().to_string()),
        escape_toml(&trigger_path.display().to_string()),
        escape_toml(&log_path.display().to_string()),
    );
    std::fs::write(&fixture.paths().global_config, global_config).expect("write global config");

    let mcp_sink = Arc::new(RecordingMcpSink::default());
    let runtime = AppRuntime::start(
        fixture
            .options()
            .with_mcp_auth_sink(Arc::clone(&mcp_sink) as Arc<dyn McpAuthEventSink>),
        Arc::new(NoopSink),
    )
    .await;
    let bootstrap = runtime.bootstrap().await.expect("bootstrap");
    assert!(
        bootstrap
            .warnings
            .iter()
            .all(|warning| !warning.contains("`live`")),
        "live stdio MCP server failed to connect: {:?}",
        bootstrap.warnings
    );
    assert_eq!(
        spawn_count(&log_path),
        1,
        "the display runtime connected one MCP child at startup"
    );

    // Before the notification: one prompt, counts 1/1/1, and only the old tool.
    let menu_before = runtime.composer_menu().await.expect("composer menu before");
    assert_eq!(
        composer_prompt_names(&menu_before),
        vec!["review".to_owned()]
    );
    let overview_before = runtime.settings_overview().await.expect("overview before");
    let row = mcp_row(&overview_before, "live");
    assert!(row.connected);
    assert_eq!(
        (row.tool_count, row.prompt_count, row.resource_count),
        (1, 1, 1)
    );
    assert!(runtime
        .bootstrap()
        .await
        .expect("bootstrap before")
        .running_session_ids
        .is_empty());

    // Flip the mock's shared state and push tools/prompts/resources list_changed.
    std::fs::write(&trigger_path, "go").expect("write trigger");

    let tools_event = mcp_sink
        .wait_for_catalog(
            "tools list_changed applied",
            |event| event.change == McpCatalogEventKind::Tools,
            WAIT,
        )
        .await;
    assert_eq!(tools_event.server, "live");
    assert!(tools_event.generation >= 1);
    assert!(tools_event.uri.is_none());
    let prompts_event = mcp_sink
        .wait_for_catalog(
            "prompts list_changed applied",
            |event| event.change == McpCatalogEventKind::Prompts,
            WAIT,
        )
        .await;
    assert_eq!(prompts_event.server, "live");
    let resources_event = mcp_sink
        .wait_for_catalog(
            "resources list_changed applied",
            |event| event.change == McpCatalogEventKind::Resources,
            WAIT,
        )
        .await;
    assert_eq!(resources_event.server, "live");
    assert_eq!(
        spawn_count(&log_path),
        1,
        "no reconnect/restart: the display runtime's existing MCP child was reused"
    );

    // The displayed runtime's live caches drive the composer menu and Settings overview.
    let menu_after = runtime.composer_menu().await.expect("composer menu after");
    assert_eq!(
        composer_prompt_names(&menu_after),
        vec!["review".to_owned(), "summary".to_owned()],
        "new MCP prompt appears in the composer slash menu without restart"
    );
    let summary = menu_after
        .mcp_prompts
        .iter()
        .find(|prompt| prompt.name == "summary")
        .expect("summary composer prompt");
    assert_eq!(summary.server, "live");
    assert!(summary.command.ends_with(":summary"), "{}", summary.command);
    let overview_after = runtime.settings_overview().await.expect("overview after");
    let row = mcp_row(&overview_after, "live");
    assert!(row.connected);
    assert_eq!(
        (
            row.tool_count,
            row.prompt_count,
            row.resource_count,
            row.resource_template_count
        ),
        (2, 2, 2, 0),
        "Settings MCP counts follow the live caches"
    );
    assert_eq!(spawn_count(&log_path), 1);

    // Next turn: a fresh turn runtime connects to the same stdio server, whose shared state now
    // serves the grown catalog; the provider request advertises `live_pong`.
    runtime
        .send_prompt("Use the live catalog now.")
        .await
        .expect("start turn after catalog change");
    let _ = wait_until_idle(&runtime, WAIT).await;
    let requests = provider.requests();
    let tool_requests: Vec<Vec<String>> = requests
        .iter()
        .map(|body| request_tool_names(body))
        .filter(|names| !names.is_empty())
        .collect();
    assert!(
        !tool_requests.is_empty(),
        "provider received no turn request with tools"
    );
    let turn_tools = tool_requests.last().expect("last tool request");
    assert!(
        turn_tools.iter().any(|name| name == "live_pong"),
        "next turn lacks the refreshed MCP tool: {turn_tools:?}"
    );
    assert!(
        turn_tools.iter().any(|name| name == "live_ping"),
        "next turn dropped the original MCP tool: {turn_tools:?}"
    );
    assert!(
        turn_tools
            .iter()
            .any(|name| name == "subscribe_mcp_resource"),
        "next turn lacks the MCP subscription tools: {turn_tools:?}"
    );

    let before_loss = spawn_count(&log_path);
    let prompts = runtime
        .list_mcp_prompts(&bootstrap.workspace_path)
        .await
        .unwrap();
    assert_eq!(prompts.len(), 2);
    let prior_generation = mcp_sink
        .catalog()
        .iter()
        .map(|event| event.generation)
        .max()
        .unwrap();
    assert!(runtime
        .invoke_mcp_prompt(
            &bootstrap.workspace_path,
            prompts
                .iter()
                .find(|prompt| prompt.name == "summary")
                .expect("summary prompt"),
            Default::default()
        )
        .await
        .is_err());
    mcp_sink
        .wait_for_catalog(
            "disconnected prompt catalog",
            |event| {
                event.generation > prior_generation && event.change == McpCatalogEventKind::Prompts
            },
            WAIT,
        )
        .await;
    assert!(runtime
        .list_mcp_prompts(&bootstrap.workspace_path)
        .await
        .unwrap()
        .is_empty());
    let overview = runtime.settings_overview().await.unwrap();
    let row = mcp_row(&overview, "live");
    assert!(!row.connected);
    assert_eq!(
        (row.tool_count, row.prompt_count, row.resource_count),
        (0, 0, 0)
    );
    assert_eq!(spawn_count(&log_path), before_loss);
    runtime.shutdown().await;
    provider.shutdown().await;
}
