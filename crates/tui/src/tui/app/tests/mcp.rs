use super::*;
use crate::tui::mcp::Picker;
use crossterm::event::KeyEventKind;

const CHILD: &str = "TRUONGCODE_MCP_PICKER_TEST";
const PRIVATE: &str = "local-transport-only-9c";

/// Run this test binary as the cross-platform, line-oriented stdio peer.
#[test]
fn picker_stdio_peer() {
    use std::io::{BufRead, Write};
    if std::env::var(CHILD).as_deref() != Ok(PRIVATE) {
        return;
    }
    let mut stdout = std::io::stdout().lock();
    let action = std::env::var("TRUONGCODE_MCP_PICKER_CHANGE").unwrap_or_default();
    let mut changed = false;
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id") else { continue };
        let result = match msg["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion":"2025-06-18", "capabilities":{"tools":{},"prompts":{},"resources":{}},
                "serverInfo":{"name":"demo","version":"1"},"instructions":"Picker instruction"
            }),
            Some("tools/list") if changed => json!({"tools":[
                {"name":"replacement","description":"Replacement","inputSchema":{"type":"object"}},
                {"name":"other","description":"Other","inputSchema":{"type":"object"}}
            ]}),
            Some("prompts/get") => {
                json!({"messages":[{"role":"user","content":{"type":"text","text":"Review"}}]})
            }
            Some("tools/list") => {
                json!({"tools":[{"name":"ping","description":"A ping tool","inputSchema":{"type":"object"}}]})
            }
            Some("resources/list") => json!({"resources":[{"uri":"file:///notes","name":"notes"}]}),
            Some("resources/templates/list") => json!({"resourceTemplates":[]}),
            Some("prompts/list") => json!({"prompts":[{"name":"review"}]}),
            _ => json!({}),
        };
        writeln!(
            stdout,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"result":result})
        )
        .unwrap();
        stdout.flush().unwrap();
        if msg["method"] == "prompts/get" && !changed {
            if action == "exit" {
                break;
            }
            if action == "refresh" {
                changed = true;
                writeln!(
                    stdout,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"})
                )
                .unwrap();
                stdout.flush().unwrap();
            }
        }
    }
    std::process::exit(0);
}

pub(super) fn entry(name: &str, enabled: bool) -> String {
    let exe = std::env::current_exe().unwrap();
    format!(
        r#"
[mcp.servers."{name}"]
transport="stdio"
enabled={enabled}
command={}
args=["--exact","tui::app::tests::mcp::picker_stdio_peer","--nocapture","--format","terse","--test-threads=1"]
[mcp.servers."{name}".env]
{CHILD}="{PRIVATE}"
"#,
        json!(exe)
    )
}

fn menu(host: &Host) -> &Picker {
    let Overlay::Mcp(picker) = &host.state.overlay else {
        panic!("expected the MCP picker")
    };
    picker
}

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 100, 22)
}

async fn toggle(host: &mut Host) {
    host_key_plain(host, KeyCode::Enter).await;
    let view = draw(host);
    assert!(view.contains("Ctrl+Y Confirm") && !view.contains(PRIVATE));
    let ticket = menu(host).ticket.unwrap();
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(menu(host).working);
    host_key_plain(host, KeyCode::Esc).await;
    host.execute_effect(Effect::ToggleMcp(ticket)).await;
    assert!(menu(host).working);
    let result = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Background::Mcp { .. }));
    host.handle_background(result).await;
    assert!(!menu(host).working);
    assert!(menu(host).ticket.is_none());
}

#[tokio::test]
async fn mcp_picker_switches_one_server_for_the_next_turn_without_changing_settings() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let config = entry("demo", false) + &entry("other", true);
    fixture.write_global_config(&config);
    fixture.write_workspace_file(
        "opencode.toml",
        &(fixture.read_workspace_file("opencode.toml")
            + &entry("untrusted", true)
            + &entry("demo", true)),
    );
    let mut host = test_host(&fixture).await;
    assert_eq!(host.runtime.mcp.connected_servers(), ["other"]);
    submit_draft(&mut host, "/mcps").await;
    let view = draw(&mut host);
    assert_eq!(menu(&host).rows.len(), 2);
    assert!(view.contains("Disabled by default") && view.contains("Connected · 1 tool"));
    assert!(!view.contains(PRIVATE) && !view.contains("untrusted"));
    assert!(!format!("{:?}", host.state).contains(PRIVATE));
    toggle(&mut host).await;
    assert_eq!(host.runtime.mcp.connected_servers(), ["other", "demo"]);
    assert!(draw(&mut host).contains("1 prompt · 1 resource"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "First test turn").await;
    next_turn(&mut host).await;
    let first = request_json(&provider.turn_requests()[0]);
    assert!(tool_names(&first).contains(&"demo_ping".to_owned()));
    assert!(first.to_string().contains("## MCP server: demo"));
    submit_draft(&mut host, "/mcp demo").await;
    assert_eq!(menu(&host).matches.len(), 1);
    toggle(&mut host).await;
    assert_eq!(host.runtime.mcp.connected_servers(), ["other"]);
    assert!(host
        .runtime
        .mcp
        .prompts()
        .iter()
        .all(|p| p.server != "demo"));
    assert!(host.runtime.mcp.cached_resources(Some("demo")).is_empty());
    assert!(host.runtime.mcp.catalog_generation() > 0);
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "Another test turn").await;
    next_turn(&mut host).await;
    let second = request_json(&provider.turn_requests()[1]);
    assert!(!tool_names(&second).contains(&"demo_ping".to_owned()));
    assert!(tool_names(&second).contains(&"other_ping".to_owned()));
    assert!(!second.to_string().contains("## MCP server: demo"));
    assert!(second.to_string().contains("## MCP server: other"));
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).unwrap(),
        config
    );
    host.runtime.mcp.shutdown().await;
}

#[tokio::test]
async fn mcp_picker_requires_a_visible_review_and_guards_the_same_session() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&(entry("demo", false) + &entry("other", false)));
    let mut host = test_host(&fixture).await;
    host_type(&mut host, "untouched draft").await;
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "mcp").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    host.state.handle_paste("demo");
    assert_eq!(menu(&host).matches.len(), 1);
    host_key_plain(&mut host, KeyCode::Enter).await;
    let ticket = menu(&host).ticket.unwrap();
    host.execute_effect(Effect::ToggleMcp(ticket)).await;
    assert!(!menu(&host).working);
    assert!(draw(&mut host).contains("Start process · demo"));
    fork_picker::draw(&mut host, 20, 7);
    assert!(!menu(&host).visible);
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(!menu(&host).working);
    draw(&mut host);
    let mut repeat = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
    repeat.kind = KeyEventKind::Repeat;
    assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
    host.state.handle_paste("other\ny");
    host_key_plain(&mut host, KeyCode::Down).await;
    assert_eq!(menu(&host).selection().unwrap().name, "demo");
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    host.execute_effect(Effect::ToggleMcp(ticket)).await;
    assert!(!menu(&host).working);
    host.active_job = Some(99);
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none());
    assert!(host.runtime.mcp.servers().is_empty());
    assert_eq!(host.state.composer.text(), "untouched draft");
    host.active_job = None;
    host.execute_effect(Effect::OpenMcp {
        session: Uuid::new_v4(),
        query: String::new(),
    })
    .await;
    assert!(host.state.overlay.is_none());
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_picker_never_reassigns_a_disconnected_tools_permission_namespace() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&(entry("a.b", true) + &entry("a_b", false)));
    let mut host = test_host(&fixture).await;
    assert!(!host.runtime.mcp.disconnect("a_b").await);
    submit_draft(&mut host, "/mcp").await;
    toggle(&mut host).await;
    assert!(host.runtime.mcp.servers().is_empty());
    host_key_plain(&mut host, KeyCode::Down).await;
    toggle(&mut host).await;
    assert_eq!(host.runtime.mcp.servers()[0].namespace, "a_b_2");
    host_key_plain(&mut host, KeyCode::Up).await;
    toggle(&mut host).await;
    assert_eq!(host.runtime.mcp.servers()[1].namespace, "a_b");
    host.runtime.mcp.shutdown().await;
}

#[tokio::test]
async fn mcp_picker_hides_raw_failures_and_ignores_ambiguous_names() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&format!("{}{}\n[mcp.servers.missing]\ntransport='stdio'\nenabled=false\ncommand='unknown-command-{PRIVATE}'\n",entry("x",false),entry(" x",false)));
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/mcps").await;
    assert!(draw(&mut host).contains("Ambiguous server name"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).ticket.is_none());
    host_type(&mut host, "missing").await;
    toggle(&mut host).await;
    let view = draw(&mut host);
    assert!(view.contains("Connection failed") && !view.contains(PRIVATE));
    assert!(host.runtime.mcp.servers().is_empty());
    assert!(provider.turn_requests().is_empty());
}

async fn change_picker_peer(host: &mut Host) {
    host.runtime
        .mcp
        .get_prompt("demo", "review", &Default::default())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), host.mcp_changes.recv())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn mcp_process_exit_expires_visible_confirmation_and_disappears_from_default_turn() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        &(entry("demo", true) + "TRUONGCODE_MCP_PICKER_CHANGE = 'exit'\n" + &entry("peer", true)),
    );
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/mcps demo").await;
    assert!(draw(&mut host).contains("Connected"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    draw(&mut host);
    let stale = menu(&host).ticket.unwrap();
    change_picker_peer(&mut host).await;
    assert!(host.sync_mcp_picker());
    assert!(draw(&mut host).contains("Disconnected"));
    assert_eq!(menu(&host).query, "demo");
    assert_eq!(menu(&host).selection().unwrap().name, "demo");
    assert!(menu(&host).ticket.is_none());
    host.execute_effect(Effect::ToggleMcp(stale)).await;
    assert_eq!(host.runtime.mcp.connected_servers(), ["peer"]);
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "Inspect").await;
    next_turn(&mut host).await;
    let request = request_json(&provider.turn_requests()[0]);
    assert!(!tool_names(&request).contains(&"demo_ping".to_owned()));
    assert!(tool_names(&request).contains(&"peer_ping".to_owned()));
    assert!(!system_text(&request).contains("## MCP server: demo"));
    assert!(system_text(&request).contains("## MCP server: peer"));
    assert!(!host.mcp_runner_stale());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn mcp_tool_change_updates_next_turn_even_if_input_precedes_picker_refresh() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture
        .write_global_config(&(entry("demo", true) + "TRUONGCODE_MCP_PICKER_CHANGE = 'refresh'\n"));
    let mut host = test_host(&fixture).await;
    assert!(!host.mcp_runner_stale());
    let old_runner = host.runner.clone();
    change_picker_peer(&mut host).await;
    assert!(host.mcp_runner_stale());
    submit_draft(&mut host, "Inspect the new tools").await;
    next_turn(&mut host).await;
    let request = request_json(&provider.turn_requests()[0]);
    let names = tool_names(&request);
    assert!(!names.contains(&"demo_ping".to_owned()));
    assert!(names.contains(&"demo_replacement".to_owned()));
    assert!(names.contains(&"demo_other".to_owned()));
    assert!(system_text(&request).contains("## MCP server: demo"));
    assert!(!host.mcp_runner_stale());
    assert!(!old_runner.is_cancelled());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}
