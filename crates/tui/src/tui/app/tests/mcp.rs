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
    let refresh_resources = matches!(action.as_str(), "resources" | "quiet-resources");
    let mut resource_revision = 0;
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id") else { continue };
        // A flushed line is not an acknowledgement. Only the second
        // request proves that the caller consumed the entire first reply,
        // including the manager's final prompt identity check.
        if action == "exit" && changed && msg["method"] == "prompts/get" {
            break;
        }
        let result = match msg["method"].as_str() {
            Some("initialize") if matches!(action.as_str(), "direct" | "quiet") => json!({
                "protocolVersion":"2025-06-18","capabilities":{"tools":{}},
                "serverInfo":{"name":"demo","version":"1"},
                "instructions":if action=="direct" {"Only the direct tool is available."} else {""}
            }),
            Some("initialize") => json!({
                "protocolVersion":"2025-06-18", "capabilities":{"tools":{},"prompts":{},"resources":{}},
                "serverInfo":{"name":"demo","version":"1"},
                "instructions":if action=="quiet-resources" {""} else {"Picker instruction"}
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
            Some("resources/list") if refresh_resources => {
                let items = match resource_revision {
                    1 => json!([{"uri":"file:///notes","name":"notes"}]),
                    2 => json!([
                        {"uri":"ui://demo/private","name":"private view"},
                        {"uri":"file:///notes","name":"renamed"}
                    ]),
                    _ => json!([{"uri":"file:///denied","name":"denied"}]),
                };
                json!({"resources":items})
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
                changed = true;
                continue;
            }
            if refresh_resources {
                resource_revision += 1;
                writeln!(
                    stdout,
                    "{}",
                    json!({"jsonrpc":"2.0","method":"notifications/resources/list_changed"})
                )
                .unwrap();
                stdout.flush().unwrap();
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

fn mcp_confirm_effects(host: &mut Host) -> Vec<Effect> {
    // Inspect effects without ever connecting a peer for an invalid action.
    host.state.handle_key(
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
        Instant::now(),
    )
}

#[tokio::test]
async fn mcp_search_server_and_status_keep_the_caret_and_remove_whole_graphemes() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_global_config(&(entry("demo", false) + &entry("extra", false)));
    let mut host = test_host(&fixture).await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(20);
        for (command, title) in [
            ("/mcps", "MCP servers"),
            ("/status mcp", "MCP status · Read-only"),
        ] {
            submit_draft(&mut host, command).await;
            host.state.handle_paste("demo👩‍💻e\u{301}");
            host_key_plain(&mut host, KeyCode::Backspace).await;
            assert_eq!(menu(&host).query, "demo👩‍💻");
            host_key_plain(&mut host, KeyCode::Backspace).await;
            assert_eq!(menu(&host).query, "demo");
            assert_eq!(menu(&host).selection().unwrap().name, "demo");
            let screen = draw(&mut host);
            assert!(
                screen.contains(&format!("{title} · 1 of 2   Filter · demo▌")),
                "{screen}"
            );
            host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
            assert!(draw(&mut host).contains(&format!("{title} · 2 of 2   ▌Search MCP servers")));
            let long = format!("PRIVATE_{}👩‍💻TAIL", "a".repeat(90));
            host.state.handle_paste(&long);
            for width in [110, 44, 31] {
                let view = fork_picker::draw(&mut host, width, 18);
                assert!(
                    view.contains("👩‍💻") && view.contains("TAIL▌") && view.contains("Filter · …"),
                    "{view}"
                );
                assert!(
                    !view.contains("PRIVATE_") && !view.contains(PRIVATE),
                    "{view}"
                );
            }
            assert_eq!(menu(&host).query, long);
            host.state.handle_paste("\u{202e}REJECT_ME");
            let rejected = draw(&mut host);
            assert!(
                rejected.contains("Filter rejected")
                    && !rejected.contains("REJECT_ME")
                    && !rejected.contains("TAIL")
            );
            host_key_plain(&mut host, KeyCode::End).await;
            assert!(menu(&host).filter_rejected && menu(&host).selection().is_none());
            host_key_plain(&mut host, KeyCode::Esc).await;
        }
    }
    assert!(host.runtime.mcp.servers().is_empty());
}

#[tokio::test]
async fn mcp_search_home_and_end_stay_in_filtered_rows_and_cannot_retarget_a_pending_connection() {
    let fixture = TuiFixture::new("http://127.0.0.1:1");
    fixture.write_global_config(
        &(entry("core_first", false) + &entry("extra", false) + &entry("core_last", false)),
    );
    let mut host = test_host(&fixture).await;
    for command in ["/mcps", "/status mcp"] {
        submit_draft(&mut host, command).await;
        host.state.handle_paste("core");
        let screen = draw(&mut host);
        assert!(
            screen.contains("2 of 3") && screen.contains("Home / End"),
            "{screen}"
        );
        assert_eq!(menu(&host).selection().unwrap().name, "core_first");
        for (mods, kind) in [
            (KeyModifiers::SHIFT, KeyEventKind::Press),
            (KeyModifiers::CONTROL, KeyEventKind::Press),
            (KeyModifiers::NONE, KeyEventKind::Repeat),
            (KeyModifiers::NONE, KeyEventKind::Release),
        ] {
            let key = KeyEvent::new_with_kind(KeyCode::End, mods, kind);
            assert!(host.state.mcp_key(key).is_empty());
            assert_eq!(menu(&host).selection().unwrap().name, "core_first");
        }
        host_key_plain(&mut host, KeyCode::End).await;
        assert_eq!(menu(&host).selection().unwrap().name, "core_last");
        assert_eq!(menu(&host).query, "core");
        assert!(menu(&host).ticket.is_none());
        assert!(draw(&mut host).contains("› core_last"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(mcp_confirm_effects(&mut host).is_empty());
        if menu(&host).status_only() {
            assert!(menu(&host).ticket.is_none());
        } else {
            let ticket = menu(&host).ticket.unwrap();
            let view = draw(&mut host);
            assert!(
                view.contains("Start process · core_last")
                    && !view.contains("Filter · core")
                    && !view.contains("Home / End")
            );
            host_key_plain(&mut host, KeyCode::Home).await;
            assert_eq!(menu(&host).selection().unwrap().name, "core_last");
            let stale = mcp_confirm_effects(&mut host);
            assert_eq!(stale, [Effect::ToggleMcp(ticket)]);
            host_key_plain(&mut host, KeyCode::Esc).await;
            host.handle_terminal_event(Event::FocusLost).await;
            host_key_plain(&mut host, KeyCode::Home).await;
            assert_eq!(menu(&host).selection().unwrap().name, "core_last");
            host.handle_terminal_event(Event::FocusGained).await;
            host_key_plain(&mut host, KeyCode::Home).await;
            assert_eq!(menu(&host).selection().unwrap().name, "core_first");
            host.execute_effect(stale[0].clone()).await;
            assert!(!menu(&host).working && menu(&host).ticket.is_none());
        }
        host_key_plain(&mut host, KeyCode::Home).await;
        assert!(draw(&mut host).contains("› core_first"));
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
        assert!(host.runtime.mcp.servers().is_empty());
    }
}

#[tokio::test]
async fn mcp_selection_guard_drops_incomplete_filters_and_never_refreshes_an_old_choice() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&(entry("demo", false) + &entry("other", false)));
    let mut host = test_host(&fixture).await;
    for command in ["/mcps", "/status mcp"] {
        submit_draft(&mut host, command).await;
        let health = menu(&host).status_only();
        for bad in [
            "x".repeat(crate::tui::paste::MAX_PASTE_BYTES + 1),
            format!("{}東", " ".repeat(124)),
            "\n".into(),
            "\u{2067}".into(),
        ] {
            host.state.handle_paste("demo");
            assert_eq!(menu(&host).selection().unwrap().name, "demo");
            assert!(draw(&mut host).contains("Disabled by default"));
            host.handle_terminal_event(Event::Paste(bad)).await;
            assert!(menu(&host).selection().is_none());
            if let Overlay::Mcp(picker) = &mut host.state.overlay {
                picker.rows[1].status = "updated".into();
            }
            assert!(host.sync_mcp_picker());
            let view = fork_picker::draw(&mut host, 42, 12);
            assert!(
                view.contains("Filter rejected") && view.contains("Ctrl+U"),
                "{view}"
            );
            assert!(!view.contains("demo") && !view.contains("Confirm"));
            assert!(menu(&host).query.is_empty());
            for code in [
                KeyCode::Enter,
                KeyCode::Tab,
                KeyCode::F(5),
                KeyCode::Backspace,
            ] {
                host_key_plain(&mut host, code).await;
            }
            let repeat = KeyEvent::new_with_kind(
                KeyCode::Char('u'),
                KeyModifiers::CONTROL,
                KeyEventKind::Repeat,
            );
            assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
            host.state.handle_paste("demo");
            assert!(menu(&host).selection().is_none());
            assert!(menu(&host).ticket.is_none());
            assert_eq!(menu(&host).status_only(), health);
            host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
            assert_eq!(menu(&host).matches.len(), 2);
            let query = "🦊".repeat(128);
            host.state.handle_paste(&query);
            assert_eq!(menu(&host).query, query);
            host_key_plain(&mut host, KeyCode::Char('a')).await;
            assert!(draw(&mut host).contains("Filter rejected"));
            host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    submit_draft(&mut host, &format!("/mcps demo{}X", " ".repeat(124))).await;
    assert!(draw(&mut host).contains("Filter rejected"));
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("demo");
    host_key_plain(&mut host, KeyCode::F(5)).await;
    assert_eq!(menu(&host).selection().unwrap().name, "demo");
    assert!(host.runtime.mcp.servers().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mcp_selection_guard_requires_a_new_review_if_pasted_at_confirmation() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&(entry("demo", false) + &entry("other", false)));
    let mut host = test_host(&fixture).await;
    host.state.composer.set_text("private unchanged");
    host.show_mcp(host.session_id, "demo".into());
    for paste in [
        "other".into(),
        String::new(),
        "x".repeat(crate::tui::paste::MAX_PASTE_BYTES + 1),
    ] {
        assert!(draw(&mut host).contains("demo"));
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
        host.handle_terminal_event(Event::Paste(paste)).await;
        assert!(mcp_confirm_effects(&mut host).is_empty());
        let blocked = draw(&mut host);
        assert!(
            blocked.contains("Paste ignored") && !blocked.contains("Ctrl+Y"),
            "{blocked}"
        );
        assert!(mcp_confirm_effects(&mut host).is_empty());
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(menu(&host).selection().unwrap().name, "demo");
        assert_eq!(host.state.composer.text(), "private unchanged");
    }
    assert!(host.runtime.mcp.servers().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mcp_selection_guard_disarms_on_resize_focus_and_changed_route() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&entry("demo", false));
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/mcps demo").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
    host.handle_terminal_event(Event::Resize(80, 17)).await;
    assert!(mcp_confirm_effects(&mut host).is_empty());
    assert!(host.awaiting_confirmation_frame());
    assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(mcp_confirm_effects(&mut host).is_empty());
    assert!(!draw(&mut host).contains("Ctrl+Y"));
    host.handle_terminal_event(Event::FocusGained).await;
    assert!(mcp_confirm_effects(&mut host).is_empty());
    assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
    let old = menu(&host).ticket.unwrap();
    host.state.transcript_epoch = host.state.transcript_epoch.wrapping_add(1);
    assert!(mcp_confirm_effects(&mut host).is_empty());
    assert!(host.sync_mcp_picker());
    assert!(menu(&host).ticket.is_none());
    host.execute_effect(Effect::ToggleMcp(old)).await;
    assert!(!menu(&host).working && host.runtime.mcp.servers().is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mcp_selection_guard_binds_physical_confirmation_to_one_screen_and_row() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&(entry("demo", false) + &entry("other", false)));
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/mcps").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let ticket = menu(&host).ticket.unwrap();
    let effect = Effect::ToggleMcp(ticket);
    assert!(host.awaiting_confirmation_frame());
    assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
    host.execute_effect(effect.clone()).await;
    assert!(!menu(&host).working);
    draw(&mut host);
    if let Overlay::Mcp(picker) = &mut host.state.overlay {
        // The new size can be observed before its Resize event.
        picker.check_screen(ratatui::layout::Size::new(99, 22));
    }
    assert!(mcp_confirm_effects(&mut host).is_empty());
    draw(&mut host);
    assert_eq!(mcp_confirm_effects(&mut host), [Effect::ToggleMcp(ticket)]);
    assert!(mcp_confirm_effects(&mut host).is_empty());
    for index in [1, 0] {
        if let Overlay::Mcp(picker) = &mut host.state.overlay {
            picker.selected = index;
        }
        host.execute_effect(effect.clone()).await;
        assert!(!menu(&host).working);
    }
    draw(&mut host);
    assert_eq!(mcp_confirm_effects(&mut host), [Effect::ToggleMcp(ticket)]);
    if let Overlay::Mcp(picker) = &mut host.state.overlay {
        picker.rows[1].status = "changed".into();
    }
    host.execute_effect(effect).await;
    assert!(host.state.overlay.is_none());
    assert!(host.runtime.mcp.servers().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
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
    request_picker_change(host, false).await;
}

async fn exit_picker_peer(host: &mut Host) {
    request_picker_change(host, true).await;
}

async fn request_picker_change(host: &mut Host, exit: bool) {
    host.runtime
        .mcp
        .get_prompt("demo", "review", &Default::default())
        .await
        .unwrap();
    if exit {
        let error = host
            .runtime
            .mcp
            .get_prompt("demo", "review", &Default::default())
            .await
            .unwrap_err();
        let opencode_integrations::mcp::McpError::Operation {
            server,
            operation,
            message,
        } = &error
        else {
            panic!("{error}");
        };
        assert_eq!(server, "demo");
        assert_eq!(*operation, "prompts/get");
        assert!(message.contains("closed the connection"), "{error}");
    }
    tokio::time::timeout(Duration::from_secs(8), host.mcp_changes.recv())
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn mcp_health_tracks_an_active_turn_without_exposing_management_commands() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        &(entry("demo", true)
            + "TRUONGCODE_MCP_PICKER_CHANGE = 'exit'\n"
            + &entry("offline", false)),
    );
    let mut host = test_host(&fixture).await;
    host.active_job = Some(8);
    host.turn_runner = Some(host.runner.clone());
    host.state.busy = true;
    host_type(&mut host, "/status mcp").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    let view = draw(&mut host);
    assert!(
        view.contains("MCP status") && view.contains("Read-only"),
        "{view}"
    );
    assert!(
        view.contains("Connected") && view.contains("Disabled by default"),
        "{view}"
    );
    assert!(!view.contains(PRIVATE) && !view.contains("Ctrl+D") && !view.contains("F5"));
    assert!(menu(&host).status_only());
    assert!(view.contains("browse") && view.contains("close"), "{view}");
    // A Windows temp folder can happen to contain a shortcut name. Keep
    // the entire read-only screen free of absolute welcome paths.
    let real = std::mem::replace(
        &mut host.state.workspace_root,
        std::path::PathBuf::from(r"C:\Users\tester\AppData\Local\Temp\.tmpkF5a7d\workspace"),
    );
    let exposed = draw(&mut host);
    host.state.workspace_root = real;
    assert!(
        !exposed.contains(PRIVATE)
            && !exposed.contains("Ctrl+D")
            && !exposed.contains("F5")
            && !exposed.contains("AppData"),
        "{exposed}"
    );
    assert!(exposed.contains("Connected") && exposed.contains("Read-only"));
    assert!(exposed.contains("workspace root"));
    host_type(&mut host, "demo").await;
    for key in [KeyCode::Enter, KeyCode::Tab, KeyCode::F(5)] {
        host_key_plain(&mut host, key).await;
    }
    for key in ['d', 'y'] {
        host_key(&mut host, KeyCode::Char(key), KeyModifiers::CONTROL).await;
    }
    assert!(menu(&host).ticket.is_none() && menu(&host).diagnosis.is_none());
    assert_eq!(menu(&host).query, "demo");
    assert_eq!(host.runtime.mcp.connected_servers(), ["demo"]);
    exit_picker_peer(&mut host).await;
    assert!(host.sync_mcp_picker());
    let view = draw(&mut host);
    assert!(
        view.contains("Disconnected") && view.contains("Read-only"),
        "{view}"
    );
    assert_eq!(menu(&host).query, "demo");
    assert_eq!(menu(&host).selection().unwrap().name, "demo");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).ticket.is_none());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    assert!(host.state.busy && host.active_job == Some(8));
    assert!(host.mcp_runner_stale() && !host.turn_runner.as_ref().unwrap().is_cancelled());
    assert!(host.state.queued().is_none() && host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn mcp_health_refreshes_auth_without_touching_connection_management() {
    use crate::tui::mcp::View;
    for (auth, notice) in [
        (McpAuthState::Pending, Some("Authentication pending")),
        (McpAuthState::NeedsAuth, Some("Needs authentication")),
        (McpAuthState::Error, Some("Authentication failed")),
        (McpAuthState::None, None),
        (McpAuthState::Authorized, None),
    ] {
        assert_eq!(View::Status.auth_notice(auth), notice);
        assert_eq!(View::Manage.auth_notice(auth), None);
    }
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&entry(TEST_ID, false));
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/status mcp").await;
    let Overlay::Mcp(view) = &mut host.state.overlay else {
        panic!("expected health view")
    };
    view.rows[0].auth = McpAuthState::NeedsAuth;
    host.refresh_mcp_auth_status();
    assert_eq!(menu(&host).rows[0].auth, McpAuthState::None);
    assert!(menu(&host).status_only());
    assert!(host.runtime.mcp.servers().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mcp_health_filters_failures_but_never_retries_or_exports_them() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_workspace_file(
        "opencode.toml",
        &(fixture.read_workspace_file("opencode.toml") + &entry("untrusted", true)),
    );
    let mut host = failed_mcp(&fixture).await;
    let managed = fork_picker::draw(&mut host, 160, 24);
    for action in ["Ctrl+D", "Enter", "F5"] {
        assert!(managed.contains(action), "{action} in {managed}");
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    submit_draft(&mut host, "/status mcp").await;
    let view = fork_picker::draw(&mut host, 160, 24);
    assert!(view.contains("Read-only") && view.contains("Connection failed"));
    for hidden in [
        "untrusted",
        PRIVATE,
        "unsafe.invalid",
        "retry",
        "Ctrl+D",
        "Enter",
        "F5",
        "Ctrl+Y",
    ] {
        assert!(!view.contains(hidden), "{hidden} in {view}");
    }
    assert_eq!(menu(&host).rows.len(), 1);
    host_type(&mut host, "failed").await;
    assert_eq!(menu(&host).matches.len(), 1);
    host_key_plain(&mut host, KeyCode::Char('!')).await;
    assert!(draw(&mut host).contains("No matching server"));
    host_key_plain(&mut host, KeyCode::Backspace).await;
    let narrow = fork_picker::draw(&mut host, 38, 13);
    assert!(
        narrow.contains("MCP status") && narrow.contains("Connection failed"),
        "{narrow}"
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(menu(&host).ticket.is_none());
    host.handle_terminal_event(Event::FocusLost).await;
    assert!(host.state.overlay.is_none() && host.state.composer.is_empty());
    assert!(host.runtime.mcp.servers().is_empty());
    assert!(host
        .runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn mcp_health_rechecks_the_request_owner_and_closes_before_permissions() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&entry(TEST_ID, false));
    let mut host = test_host(&fixture).await;
    for case in ["worker", "different", "archive", "changed", "model"] {
        let id = host.session_id;
        let model = host.state.model_id.clone();
        host.state.composer.set_text("/status mcp");
        let effects = press_key(&mut host.state, KeyCode::Enter);
        assert!(matches!(effects.as_slice(), [Effect::ShowMcpStatus(owner)] if *owner == id));
        match case {
            "worker" => host.state.worker_parent = Some(Uuid::new_v4()),
            "different" => host.state.session_id = Some(Uuid::new_v4()),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(id, true)
                .unwrap(),
            "changed" => host.state.composer.set_text("unrelated draft"),
            _ => host.state.model_id = "other".into(),
        }
        let draft = host.state.composer.text();
        host.execute_effect(effects.into_iter().next().unwrap())
            .await;
        assert_eq!(host.state.composer.text(), draft);
        assert!(host.state.overlay.is_none(), "{case}");
        host.state.worker_parent = None;
        host.state.session_id = Some(id);
        host.state.model_id = model;
        host.runtime
            .repository
            .set_session_archived(id, false)
            .unwrap();
        host.state.composer.clear();
    }
    submit_draft(&mut host, "/status mcp").await;
    assert!(menu(&host).status_only());
    host.state.transcript_epoch += 1;
    assert!(host.sync_mcp_picker());
    assert!(host.state.overlay.is_none());
    submit_draft(&mut host, "/status mcp").await;
    assert!(menu(&host).status_only());
    host.state
        .present_permission(opencode_core::PermissionRequest {
            id: Uuid::new_v4(),
            session_id: host.session_id,
            action: opencode_core::PermissionAction::Read,
            target: "waiting".into(),
            description: None,
        });
    assert!(host.state.overlay.is_none());
    assert!(host.state.pending_permission.is_some());
    assert!(host.runtime.mcp.servers().is_empty() && provider.turn_requests().is_empty());
    provider.shutdown();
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
    exit_picker_peer(&mut host).await;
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

use crate::tui::mcp::{Issue, QUESTION};
use opencode_integrations::mcp::{McpAuthState, McpServerOutcome};

const TEST_ID: &str = "SERVER_NOT_FOR_EXPORT";

async fn failed_mcp(fixture: &TuiFixture) -> Host {
    fixture.write_global_config(&entry(TEST_ID, false));
    let mut host = test_host(fixture).await;
    host.runtime
        .update_mcp_connection(McpServerOutcome::Failed {
            name: TEST_ID.into(),
            error: format!("https://unsafe.invalid/{PRIVATE}\x1b]52;opaque\x07"),
        });
    submit_draft(&mut host, "/mcps").await;
    host
}

fn help_ticket(host: &mut Host, code: char) -> Uuid {
    let effects = host.state.handle_key(
        KeyEvent::new(KeyCode::Char(code), KeyModifiers::NONE),
        Instant::now(),
    );
    let [Effect::McpHelp(ticket)] = effects.as_slice() else {
        panic!("missing troubleshooting effect")
    };
    *ticket
}

async fn details(host: &mut Host) {
    let rows = draw(host);
    assert!(rows.contains("Ctrl+D Troubleshoot"));
    host_key(host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(menu(host).diagnosis.is_some());
}

#[tokio::test]
async fn mcp_help_exports_a_fixed_summary_and_prepares_an_unsent_editable_draft() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = failed_mcp(&fixture).await;
    host_key(&mut host, KeyCode::Char('d'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).diagnosis.is_none());
    details(&mut host).await;
    host_key_plain(&mut host, KeyCode::Char('i')).await;
    assert!(host.state.composer.is_empty());
    let view = draw(&mut host);
    for part in [
        "MCP troubleshooting",
        "Copy summary",
        "Local stdio",
        "Process connection failed",
        "Standard output",
        "Help me troubleshoot",
        "C copy · I draft",
    ] {
        assert!(view.contains(part), "missing {part}");
    }
    for part in [
        PRIVATE,
        TEST_ID,
        "unsafe.invalid",
        "opaque",
        "picker_stdio_peer",
    ] {
        assert!(!view.contains(part));
        assert!(!format!("{:?}", host.state.overlay).contains(part));
    }
    let ticket = help_ticket(&mut host, 'c');
    assert_eq!(host.take_mcp_help(Uuid::new_v4()), None);
    let summary = host.take_mcp_help(ticket).unwrap();
    assert_eq!(
        summary,
        "MCP connection\nTransport · Local stdio\nProblem · Process connection failed"
    );
    assert_eq!(host.take_mcp_help(ticket), None);
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(menu(&host).ticket.is_none());
    host_key_plain(&mut host, KeyCode::Char('I')).await;
    assert!(matches!(host.state.overlay, Overlay::None));
    assert_eq!(
        host.state.composer.text(),
        format!("{QUESTION}\n\n{summary}")
    );
    assert!(!host.state.busy && host.runtime.mcp.servers().is_empty());
    host_key_plain(&mut host, KeyCode::Char('!')).await;
    assert!(host.state.composer.text().ends_with("failed!"));
    assert!(host.state.composer.history().is_empty());
    assert!(provider.turn_requests().is_empty());
    assert_eq!(
        std::fs::read_to_string(&fixture.paths.global_config).unwrap(),
        entry(TEST_ID, false)
    );
}

#[tokio::test]
async fn mcp_help_requires_all_pages_and_preserves_the_picker_and_draft_on_escape() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = failed_mcp(&fixture).await;
    host.state.composer.set_text("unchanged");
    host_type(&mut host, "SERVER").await;
    details(&mut host).await;
    let first = fork_picker::draw(&mut host, 41, 11);
    assert!(first.contains("Copy summary") && !first.contains("I draft"));
    assert!(menu(&host).diagnosis.as_ref().unwrap().pages > 2);
    host_key_plain(&mut host, KeyCode::End).await;
    fork_picker::draw(&mut host, 41, 11);
    assert!(!menu(&host).diagnosis.as_ref().unwrap().ready());
    host_key_plain(&mut host, KeyCode::Home).await;
    for _ in 0..20 {
        fork_picker::draw(&mut host, 41, 11);
        if menu(&host).diagnosis.as_ref().unwrap().ready() {
            break;
        }
        host_key_plain(&mut host, KeyCode::PageDown).await;
    }
    assert!(menu(&host).diagnosis.as_ref().unwrap().ready());
    let ticket = help_ticket(&mut host, 'c');
    let tiny = fork_picker::draw(&mut host, 24, 8);
    assert!(tiny.contains("Enlarge"));
    assert!(host.take_mcp_help(ticket).is_none());
    assert!(!menu(&host).diagnosis.as_ref().unwrap().ready());
    draw(&mut host);
    host.state.handle_paste("ic\ny");
    assert_eq!(menu(&host).query, "SERVER");
    assert!(!menu(&host).diagnosis.as_ref().unwrap().ready());
    draw(&mut host);
    let repeated =
        KeyEvent::new_with_kind(KeyCode::Char('i'), KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(host.state.handle_key(repeated, Instant::now()).is_empty());
    host_key_plain(&mut host, KeyCode::Char('i')).await;
    assert!(draw(&mut host).contains("Keep draft"));
    let stale = help_ticket(&mut host, 'c');
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.take_mcp_help(stale).is_none());
    assert!(menu(&host).diagnosis.is_none());
    assert_eq!(menu(&host).query, "SERVER");
    assert_eq!(menu(&host).selection().unwrap().name, TEST_ID);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unchanged");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_help_rejects_stale_session_model_row_auth_and_permissions() {
    let provider = MockAnthropic::start().await;
    for case in 0..9 {
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = failed_mcp(&fixture).await;
        details(&mut host).await;
        draw(&mut host);
        let ticket = help_ticket(&mut host, if case % 2 == 0 { 'i' } else { 'c' });
        match case {
            0 => host.state.session_id = Some(Uuid::new_v4()),
            1 => host.state.model_id = "stale".to_owned(),
            2 => host
                .runtime
                .update_mcp_connection(McpServerOutcome::Disabled {
                    name: TEST_ID.into(),
                }),
            3 => {
                if let Overlay::Mcp(p) = &mut host.state.overlay {
                    p.rows[0].auth = McpAuthState::Error
                }
            }
            4 => fixture.write_global_config(&entry("replacement", false)),
            5 => host.state.mode = opencode_core::AgentMode::Plan,
            6 => host.state.transcript_epoch += 1,
            7 => fixture.write_workspace_file("opencode.toml", "[permissions]\nread='deny'\n"),
            _ => {
                host.state
                    .present_permission(opencode_core::PermissionRequest {
                        id: Uuid::new_v4(),
                        session_id: host.session_id,
                        action: opencode_core::PermissionAction::Read,
                        target: "private".into(),
                        description: None,
                    });
                assert!(host
                    .state
                    .handle_key(
                        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE),
                        Instant::now()
                    )
                    .is_empty());
            }
        }
        assert!(host.take_mcp_help(ticket).is_none(), "case {case}");
        assert!(host.state.composer.is_empty(), "case {case}");
        assert!(
            !matches!(&host.state.overlay,Overlay::Mcp(p) if p.diagnosis.is_some()||p.pending.is_some())
        );
    }
    assert!(provider.turn_requests().is_empty());
}

#[test]
fn mcp_help_splits_remote_failures_and_auth_without_exporting_actions() {
    use opencode_integrations::mcp::McpTransport;
    for (auth, failed, expected) in [
        (McpAuthState::NeedsAuth, false, Some(Issue::SignIn)),
        (McpAuthState::Error, true, Some(Issue::Authorization)),
        (McpAuthState::Pending, true, None),
        (McpAuthState::None, false, None),
        (McpAuthState::Authorized, true, Some(Issue::Http)),
    ] {
        assert!(Issue::failed(McpTransport::StreamableHttp, auth, failed) == expected);
    }
    for (issue, problem, action) in [
        (Issue::Http, "Remote connection failed", "proxy"),
        (
            Issue::Authorization,
            "Authorization failed",
            "Renew sign-in",
        ),
        (Issue::SignIn, "Sign-in required", "trusted sign-in flow"),
    ] {
        assert_eq!(
            issue.summary(),
            format!("MCP connection\nTransport · Streamable HTTP\nProblem · {problem}")
        );
        assert!(issue.steps().contains(action));
    }
    assert_eq!(
        Issue::Ambiguous.summary(),
        "MCP setup\nProblem · Ambiguous server name"
    );
}

#[tokio::test]
async fn mcp_guidance_tracks_build_plan_and_back_without_a_catalog_event() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        &(entry("direct", true)
            + "TRUONGCODE_MCP_PICKER_CHANGE='direct'\n"
            + &entry("library", true)),
    );
    let mut host = test_host(&fixture).await;
    let generation = host.runtime.mcp.tool_generation();
    let build = host.runner.clone();
    submit_draft(&mut host, "/plan").await;
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert!(host.mcp_runner_stale());
    submit_draft(&mut host, "Inspect the plan").await;
    next_turn(&mut host).await;
    let plan = request_json(&provider.turn_requests()[0]);
    assert!(!tool_names(&plan).contains(&"direct_ping".to_owned()));
    assert!(!system_text(&plan).contains("## MCP server: direct"));
    assert!(system_text(&plan).contains("## MCP server: library"));
    assert!(!host.mcp_runner_stale() && !build.is_cancelled());
    submit_draft(&mut host, "/build").await;
    assert_eq!(host.runner.mode(), AgentMode::Build);
    submit_draft(&mut host, "Inspect the tools").await;
    next_turn(&mut host).await;
    let restored = request_json(&provider.turn_requests()[1]);
    assert!(tool_names(&restored).contains(&"direct_ping".to_owned()));
    assert!(system_text(&restored).contains("## MCP server: direct"));
    assert!(system_text(&restored).contains("## MCP server: library"));
    assert_eq!(generation, host.runtime.mcp.tool_generation());
    assert!(!host.mcp_runner_stale());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn mcp_read_only_profile_follows_allowed_resource_uris_without_reconnecting() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&format!(
        "[permissions.read]\n'mcp resource: demo:file:///denied'='deny'\n{}TRUONGCODE_MCP_PICKER_CHANGE='resources'\n",
        entry("demo", true)
    ));
    std::fs::create_dir_all(&fixture.paths.global_agents_dir).unwrap();
    std::fs::write(
        fixture.paths.global_agents_dir.join("reader.md"),
        "---\ndescription: Read a resource\nmode: primary\ntools: read_mcp_resource\n---\nResource reader",
    ).unwrap();
    let options = fixture.options();
    let runtime = Runtime::build(options.runtime_options()).await.unwrap();
    let mut host = Host::open(runtime, options, None, Some("reader".to_owned())).unwrap();
    assert_eq!(host.active_agent.as_deref(), Some("reader"));
    let initial = host.runtime.mcp.tool_generation();

    // The same peer advertises a denied URI, an allowed URI, the same
    // allowed URI renamed alongside a private UI, then the denied URI again.
    for (index, (eligible, generation)) in [(false, 0), (true, 1), (true, 1), (false, 2)]
        .into_iter()
        .enumerate()
    {
        if index > 0 {
            change_picker_peer(&mut host).await;
            assert_eq!(host.mcp_runner_stale(), index != 2);
        }
        assert_eq!(host.runtime.mcp.tool_generation(), initial + generation);
        submit_draft(&mut host, "Read the resource").await;
        next_turn(&mut host).await;
        let request = request_json(&provider.turn_requests()[index]);
        let tools = tool_names(&request);
        assert!(tools.iter().any(|tool| tool == "read_mcp_resource"));
        assert!(!tools
            .iter()
            .any(|tool| tool == "list_mcp_resources" || tool == "demo_ping"));
        assert_eq!(
            system_text(&request).contains("Picker instruction"),
            eligible
        );
        assert!(!host.mcp_runner_stale());
    }
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn mcp_resource_changes_without_guidance_leave_the_runner_current() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(
        &(entry("demo", true) + "TRUONGCODE_MCP_PICKER_CHANGE='quiet-resources'\n"),
    );
    let mut host = test_host(&fixture).await;
    assert!(host.runtime.mcp.instructions().is_empty());
    let generation = host.runtime.mcp.tool_generation();
    change_picker_peer(&mut host).await;
    assert_eq!(
        host.runtime.mcp.cached_resources(Some("demo"))[0].uri,
        "file:///notes"
    );
    assert_eq!(host.runtime.mcp.tool_generation(), generation);
    assert!(!host.mcp_runner_stale());
    assert!(provider.turn_requests().is_empty());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}

#[tokio::test]
async fn mcp_mode_toggle_without_server_hints_needs_no_refresh() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    fixture.write_global_config(&(entry("quiet", true) + "TRUONGCODE_MCP_PICKER_CHANGE='quiet'\n"));
    let mut host = test_host(&fixture).await;
    assert!(host.runtime.mcp.instructions().is_empty());
    submit_draft(&mut host, "/plan").await;
    assert_eq!(host.runner.mode(), AgentMode::Plan);
    assert!(!host.mcp_runner_stale());
    submit_draft(&mut host, "/build").await;
    assert_eq!(host.runner.mode(), AgentMode::Build);
    assert!(!host.mcp_runner_stale());
    assert!(provider.turn_requests().is_empty());
    host.runtime.mcp.shutdown().await;
    provider.shutdown();
}

mod rewind_inventory {
    use super::*;
    use opencode_core::permission::{
        PermissionAction, PermissionDecision, PermissionError, PermissionRequest,
        PermissionRequester,
    };
    use std::sync::{mpsc, Arc, Mutex};
    use tokio::sync::Notify;

    async fn key(host: &mut Host, code: KeyCode, modifiers: KeyModifiers) {
        host.handle_terminal_event(Event::Key(KeyEvent::new(code, modifiers)))
            .await;
    }

    // Pause the first ownership check after the runner has captured its
    // inventory. Let a real MCP notification land before construction ends.
    struct InventoryBarrier {
        policy: Arc<dyn PermissionRequester>,
        ready: Notify,
        published: Mutex<Option<mpsc::Receiver<()>>>,
    }

    #[async_trait::async_trait]
    impl PermissionRequester for InventoryBarrier {
        fn is_explicitly_denied(&self, action: PermissionAction, target: &str) -> bool {
            if action == PermissionAction::Mcp && target == "demo_ping" {
                if let Some(reply) = self.published.lock().unwrap().take() {
                    self.ready.notify_one();
                    tokio::task::block_in_place(|| reply.recv_timeout(Duration::from_secs(10)))
                        .unwrap();
                }
            }
            self.policy.is_explicitly_denied(action, target)
        }

        async fn request(
            &self,
            request: PermissionRequest,
        ) -> Result<PermissionDecision, PermissionError> {
            self.policy.request(request).await
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rewind_never_marks_an_older_tool_inventory_as_current() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        fixture.write_global_config(
            &(entry("demo", true) + "TRUONGCODE_MCP_PICKER_CHANGE='refresh'\n"),
        );
        let mut host = test_host(&fixture).await;
        let id = host.session_id;
        let rows = [
            Message::text(id, Role::User, "earlier", 10),
            Message::text(id, Role::Assistant, "earlier reply", 11),
            Message::text(id, Role::User, "saved tool request", 12),
            Message::text(id, Role::Assistant, "discarded reply", 13),
        ];
        for row in &rows {
            host.runtime.repository.append_message(row).unwrap();
        }
        let session = host.runtime.repository.get_session(id).unwrap().unwrap();
        host.state.begin_session(&session, &rows);
        host.state.open_navigation(true, "saved tool");
        host.bind_timeline();
        let screen = draw(&mut host);
        assert!(screen.contains("Tab Preview"), "{screen}");
        key(&mut host, KeyCode::Tab, KeyModifiers::NONE).await;
        let screen = draw(&mut host);
        assert!(screen.contains("R Rewind"), "{screen}");
        key(&mut host, KeyCode::Char('r'), KeyModifiers::NONE).await;
        let review = tokio::time::timeout(Duration::from_secs(18), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(review, Background::Rewind(_)));
        host.handle_background(review).await;
        let screen = draw(&mut host);
        assert!(screen.contains("Ctrl+R Rewind"), "{screen}");

        let (published, reply) = mpsc::channel();
        let barrier = Arc::new(InventoryBarrier {
            ready: Notify::new(),
            policy: host.runtime.permission_requester.clone(),
            published: Mutex::new(Some(reply)),
        });
        host.runtime.permission_requester = barrier.clone();
        let manager = host.runtime.mcp.clone();
        let generation = manager.tool_generation();
        let mut changes = manager.subscribe_changes();
        let refresh = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(10), barrier.ready.notified())
                .await
                .unwrap();
            manager
                .get_prompt("demo", "review", &Default::default())
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(8), changes.recv())
                .await
                .unwrap()
                .unwrap();
            published.send(()).unwrap();
        });
        key(&mut host, KeyCode::Char('r'), KeyModifiers::CONTROL).await;
        refresh.await.unwrap();
        assert_eq!(host.state.composer.text(), "saved tool request");
        assert!(host.runtime.mcp.tool_generation() > generation);
        assert_eq!(host.runner_mcp_generation, generation);
        assert!(host.mcp_runner_stale());
        let screen = draw(&mut host);
        assert!(screen.contains("Restored prompt"), "{screen}");
        key(&mut host, KeyCode::Enter, KeyModifiers::NONE).await;
        next_turn(&mut host).await;
        let names = tool_names(&request_json(&provider.turn_requests()[0]));
        assert!(names.contains(&"demo_replacement".to_owned()));
        assert!(!names.contains(&"demo_ping".to_owned()));
        assert!(!host.mcp_runner_stale());
        host.runtime.mcp.shutdown().await;
        provider.shutdown();
    }
}

#[tokio::test]
async fn mcp_toggle_opens_only_a_painted_server_and_still_needs_independent_confirmation() {
    use crossterm::event::KeyEventKind;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let config = entry("demo", false) + &entry("other", false);
    fixture.write_global_config(&config);
    fixture.write_workspace_file(
        "opencode.toml",
        &(fixture.read_workspace_file("opencode.toml") + &entry("untrusted", true)),
    );
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/mcps").await;
    let space = KeyCode::Char(' ');
    host_key_plain(&mut host, space).await;
    assert!(menu(&host).ticket.is_none());
    let view = draw(&mut host);
    assert!(
        view.contains("Space / Enter")
            && !view.contains("untrusted")
            && !view.contains("troubleshoot"),
        "{view}"
    );
    host_key_plain(&mut host, KeyCode::Down).await;
    host_key_plain(&mut host, space).await;
    assert!(menu(&host).ticket.is_none());
    fork_picker::draw(&mut host, 12, 4);
    host_key_plain(&mut host, space).await;
    assert!(menu(&host).ticket.is_none());
    draw(&mut host);
    host_key_plain(&mut host, space).await;
    let ticket = menu(&host).ticket.unwrap();
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(!menu(&host).working);
    assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
    host_key_plain(&mut host, space).await;
    assert_eq!(menu(&host).ticket, Some(ticket));
    assert!(!menu(&host).working);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Char('d')).await;
    assert!(!draw(&mut host).contains("Space / Enter"));
    host_key_plain(&mut host, space).await;
    assert_eq!(menu(&host).query, "d ");
    assert!(menu(&host).ticket.is_none());
    host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    host.state.keymap = serde_json::from_str(r#"{"keybinds":{"dialog.mcp.toggle":"f6"}}"#).unwrap();
    assert!(draw(&mut host).contains("F6 / Enter"));
    host.handle_terminal_event(Event::Key(KeyEvent::new_with_kind(
        KeyCode::F(6),
        KeyModifiers::NONE,
        KeyEventKind::Repeat,
    )))
    .await;
    assert!(menu(&host).ticket.is_none());
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert!(!menu(&host).working);
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.keymap =
        serde_json::from_str(r#"{"keybinds":{"dialog.mcp.toggle":false}}"#).unwrap();
    let view = draw(&mut host);
    assert!(!view.contains("F6 / Enter") && !view.contains("Space / Enter"));
    host_key_plain(&mut host, KeyCode::F(6)).await;
    assert!(menu(&host).ticket.is_none());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Ctrl+Y Confirm"));
    assert!(host.runtime.mcp.connected_servers().is_empty());
    assert!(provider.turn_requests().is_empty());
    host.runtime.shutdown().await;
    provider.shutdown();
}
