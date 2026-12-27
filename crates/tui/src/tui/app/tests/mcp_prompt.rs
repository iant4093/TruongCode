use super::*;
use crate::tui::mcp_prompt::{Content, Panel, Phase};

const CHILD: &str = "TRUONGCODE_MCP_PROMPT_FIXTURE";
const DRAFT: &str = r#"/demo:review 'safe topic' "" compact"#;
const TEXT: &str = "/clear\n! echo no\n@private.txt\n{{shell}}";

/// A disposable stdio peer. Only record the number of prompt requests.
/// Values in the review draft never need to be logged by this test.
#[test]
fn mcp_prompt_stdio_peer() {
    use std::io::{BufRead, Write};
    if std::env::var(CHILD).as_deref() != Ok("local-stdio-318") {
        return;
    }
    let Some(marker) = std::env::var_os("TRUONGCODE_MCP_TRACE_PATH") else {
        return;
    };
    let mut stdout = std::io::stdout().lock();
    let mut count = 0;
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match message["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":"2025-06-18","capabilities":{"prompts":{},"tools":{},"resources":{}},
                "serverInfo":{"name":"demo","version":"1"}})
            }
            Some("tools/list") => json!({"tools":[]}),
            Some("resources/list") => json!({"resources":[]}),
            Some("resources/templates/list") => json!({"resourceTemplates":[]}),
            Some("prompts/list") => json!({"prompts":[
                {"name":"review","arguments":[{"name":"topic","required":true},{"name":"style"},{"name":"format"}]},
                {"name":"summary"},{"name":"signin","arguments":[{"name":"password","required":true}]}
            ]}),
            Some("prompts/get") => {
                count += 1;
                std::fs::write(&marker, count.to_string()).unwrap();
                let params = &message["params"];
                let text = match params["name"].as_str() {
                    Some("review")
                        if params["arguments"]
                            == json!({"topic":"safe topic","style":"","format":"compact"}) =>
                    {
                        TEXT.to_owned()
                    }
                    Some("review") if params["arguments"] == json!({"topic":"brief"}) => {
                        "Optional values omitted".to_owned()
                    }
                    Some("summary") => (0..40).map(|n| format!("Line {n} · 中\n")).collect(),
                    _ => "Wrong mapping".to_owned(),
                };
                json!({"messages":[{"role":"user","content":{"type":"text","text":text}}]})
            }
            _ => json!({}),
        };
        writeln!(
            stdout,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"result":result})
        )
        .unwrap();
        stdout.flush().unwrap();
    }
    std::process::exit(0);
}

fn registration(marker: &std::path::Path) -> String {
    format!(
        r#"
[mcp.servers.demo]
transport="stdio"
command={}
args=["--exact","tui::app::tests::mcp_prompt::mcp_prompt_stdio_peer","--nocapture","--format","terse","--test-threads=1"]
[mcp.servers.demo.env]
{CHILD}="local-stdio-318"
TRUONGCODE_MCP_TRACE_PATH={}
"#,
        json!(std::env::current_exe().unwrap()),
        json!(marker)
    )
}

async fn prompt_host() -> (MockAnthropic, TuiFixture, Host, std::path::PathBuf) {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let marker = fixture.paths.data_dir.join("prompt-count");
    fixture.write_global_config(&registration(&marker));
    let host = test_host(&fixture).await;
    assert_eq!(
        host.runtime.mcp.bound_prompts().len(),
        3,
        "{:?}",
        host.runtime.mcp_outcomes
    );
    (provider, fixture, host, marker)
}

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 102, 22)
}

fn panel(host: &Host) -> &Panel {
    let Overlay::McpPrompt(panel) = &host.state.overlay else {
        panic!(
            "expected prompt review. Terminal: {}",
            rendered_screen(&host.state)
        );
    };
    panel
}

async fn fetch(host: &mut Host) {
    assert!(draw(host).contains("Ctrl+Y fetch"));
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(matches!(&panel(host).content,Content::Request(r) if r.phase==Phase::Loading));
}

async fn reply(host: &mut Host) {
    let message = tokio::time::timeout(Duration::from_secs(20), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(message, Background::McpPrompt { .. }));
    host.handle_background(message).await;
}

#[tokio::test]
async fn mcp_prompt_reviews_the_exact_server_then_sends_only_inert_reply() {
    let (provider, fixture, mut host, marker) = prompt_host().await;
    fixture.write_workspace_file("private.txt", "DONT READ THIS");
    submit_draft(&mut host, DRAFT).await;
    assert!(!marker.exists());
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    let view = draw(&mut host);
    assert!(
        view.contains("Server · demo")
            && view.contains("Prompt · review")
            && view.contains("/demo:review · 3 values"),
        "{view}"
    );
    assert!(!format!("{:?}", host.state.overlay).contains("safe topic"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!marker.exists());
    fetch(&mut host).await;
    reply(&mut host).await;
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(provider.turn_requests().is_empty());
    assert_eq!(host.state.composer.text(), DRAFT);
    let view = draw(&mut host);
    assert!(
        view.contains("To model · ")
            && view.contains("Enter send all")
            && view.contains("/clear")
            && view.contains("@private.txt"),
        "{view}"
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    next_turn(&mut host).await;
    assert!(host.state.composer.text().is_empty());
    assert_eq!(provider.turn_requests().len(), 1);
    let sent = request_json(&provider.turn_requests()[0]).to_string();
    assert!(sent.contains(&TEXT.replace('\n', "\\n")) && sent.contains("MCP prompt · demo/review"));
    assert!(!sent.contains("safe topic") && !sent.contains("DONT READ THIS"));
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1");
}

#[tokio::test]
async fn mcp_prompt_completion_picker_and_palette_are_cached_and_leave_other_drafts_alone() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    host_type(&mut host, "/demo:rev").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/demo:review ");
    host.state.composer.clear();
    host_type(&mut host, "/demo:rev").await;
    assert!(matches!(host.state.overlay, Overlay::Slash { .. }));
    assert!(draw(&mut host).contains("demo:review"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert_eq!(host.state.composer.text(), "/demo:review ");
    host_type(&mut host, "@private.txt").await;
    assert!(host.state.overlay.is_none());
    host.state.composer.clear();
    submit_draft(&mut host, "/mcps").await;
    assert!(draw(&mut host).contains("prompts"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    let view = draw(&mut host);
    assert!(
        view.contains("MCP prompts") && view.contains("/demo:review <topic> [style] [format]"),
        "{view}"
    );
    host_type(&mut host, "summ").await;
    assert!(!draw(&mut host).contains("/demo:review"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/demo:summary ");
    host.state.composer.set_text("keep this draft");
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(&mut host, "browse mcp prompts").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("MCP prompts"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "keep this draft");
    assert!(!marker.exists() && provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_partial_omitted_unknown_private_and_unbalanced_arguments_never_fall_through() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    for text in [
        "/offline:review private",
        "/demo:review ",
        "/demo:review \"unfinished",
        "/demo:review a b c d",
        "/demo:review password=mock",
        "/demo:signin private",
        "/demo:review sk-fake-key",
        "/other:review @private.txt",
    ] {
        host.state.composer.clear();
        submit_draft(&mut host, text).await;
        assert!(!host.state.busy && host.state.overlay.is_none(), "{text}");
        assert_eq!(host.state.composer.text(), text);
        assert!(host.state.take_direct_prompt().is_none());
    }
    host.state.composer.clear();
    host.submit_initial(DRAFT).await;
    assert!(host.state.composer.text().is_empty() && host.state.overlay.is_none());
    assert!(!marker.exists() && provider.turn_requests().is_empty());

    submit_draft(&mut host, "/demo:review brief").await;
    fetch(&mut host).await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Optional values omitted"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/demo:review brief");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_cancel_and_changed_composer_ignore_stale_reply() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    submit_draft(&mut host, DRAFT).await;
    fetch(&mut host).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Ctrl+Y fetch"));
    assert_eq!(host.state.composer.text(), DRAFT);
    fetch(&mut host).await;
    host.state.composer.set_text("replacement");
    reply(&mut host).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), "replacement");
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "2");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_requires_current_client_and_metadata_after_catalog_refresh() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    submit_draft(&mut host, DRAFT).await;
    assert!(draw(&mut host).contains("Ctrl+Y fetch"));
    let config = host.runtime.loaded.config.mcp_servers["demo"].clone();
    let binding = host
        .state
        .composer
        .mcp_pin()
        .unwrap()
        .binding
        .clone()
        .unwrap();
    let mut changed = binding.clone();
    Arc::make_mut(&mut changed.info).arguments.swap(0, 1);
    assert!(host.state.install_mcp_prompts(vec![changed]));
    assert!(host.state.overlay.is_none());
    assert!(host.sync_prompt_catalog());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Ctrl+Y fetch"));

    assert!(host.runtime.mcp.disconnect("demo").await);
    host.runtime.mcp.connect(&config).await.unwrap();
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none());
    assert!(host.sync_mcp_picker());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    assert_eq!(host.state.composer.text(), DRAFT);
    assert!(!marker.exists());
    host.state.composer.clear();
    submit_draft(&mut host, DRAFT).await;
    fetch(&mut host).await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Enter send all"));
    assert!(host.runtime.mcp.disconnect("demo").await);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none() && !host.state.busy);
    assert!(host.sync_mcp_picker());
    assert!(!host
        .state
        .commands
        .iter()
        .any(|row| row.name.starts_with("demo:")));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), DRAFT);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_narrow_frames_disarm_and_long_previews_allow_direct_confirmation() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    submit_draft(&mut host, "/demo:summary ").await;
    let view = fork_picker::draw(&mut host, 36, 11);
    assert!(view.contains("Enlarge to review"));
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(!marker.exists());
    fetch(&mut host).await;
    reply(&mut host).await;
    let first = draw(&mut host);
    assert!(
        first.contains("Line 0")
            && first.contains("Enter send all · ↑↓")
            && !first.contains("Line 39")
    );
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(draw(&mut host).contains("Line 39"));
    host_key_plain(&mut host, KeyCode::Home).await;
    draw(&mut host);
    host.handle_terminal_event(Event::Resize(96, 22)).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(!host.state.busy);
    assert!(draw(&mut host).contains("Line 0"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    next_turn(&mut host).await;
    let text = request_json(&provider.turn_requests()[0]).to_string();
    assert!(text.contains("Line 0") && text.contains("Line 39"));
}

#[tokio::test]
async fn mcp_prompt_stash_recall_and_undo_keep_the_original_binding() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    host.state.composer.record_prompt("ordinary");
    host_type(&mut host, DRAFT).await;
    let original = host
        .state
        .composer
        .mcp_pin()
        .unwrap()
        .binding
        .clone()
        .unwrap();
    host.state.stash_draft();
    assert!(host.state.composer.is_empty());
    assert!(host.runtime.mcp.disconnect("demo").await);
    let config = host.runtime.loaded.config.mcp_servers["demo"].clone();
    host.runtime.mcp.connect(&config).await.unwrap();
    assert!(host.sync_mcp_picker());
    host.state.restore_stash(0);
    assert!(host.state.composer.history_prev());
    host.state.refresh_completion_overlay();
    assert!(host.state.composer.history_next());
    host.state.refresh_completion_overlay();
    host.state.composer.select_all();
    host.state.composer.insert_char('x');
    host.state.refresh_completion_overlay();
    host.state.composer.undo_edit(false);
    host.state.refresh_completion_overlay();
    assert_eq!(host.state.composer.text(), DRAFT);
    assert_eq!(
        host.state.composer.mcp_pin().unwrap().binding.as_ref(),
        Some(&original)
    );
    draw(&mut host);
    assert!(!host.state.picker_barrier);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none() && !host.state.busy);
    assert!(!marker.exists() && provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_changed_workspace_busy_worker_and_permission_interruptions_block_dispatch() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    let root = host.state.workspace_root.clone();
    submit_draft(&mut host, DRAFT).await;
    draw(&mut host);
    host.state.workspace_root = root.join("elsewhere");
    host_key(&mut host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
    assert!(host.state.overlay.is_none() && !marker.exists());
    host.state.workspace_root = root;
    host.state.busy = true;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none());
    host.state.busy = false;
    host.state.worker_parent = Some(Uuid::new_v4());
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.overlay.is_none() && !marker.exists());
    host.state.worker_parent = None;
    host_key_plain(&mut host, KeyCode::Enter).await;
    fetch(&mut host).await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Enter send all"));
    let Content::Request(request) = &panel(&host).content else {
        panic!("review")
    };
    let ticket = request.ticket;
    let id = Uuid::new_v4();
    host.state
        .present_permission(opencode_core::PermissionRequest {
            id,
            session_id: host.session_id,
            action: opencode_core::PermissionAction::Read,
            target: "waiting".to_owned(),
            description: None,
        });
    assert!(host.state.overlay.is_none());
    host.execute_effect(Effect::SendMcpPrompt(ticket)).await;
    assert!(!draw(&mut host).contains("Enter send all"));
    assert!(host
        .state
        .pending_permission
        .as_ref()
        .is_some_and(|item| item.request.id == id));
    assert_eq!(host.state.composer.text(), DRAFT);
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_unsafe_incomplete_or_oversized_server_replies_stay_private() {
    let (provider, _fixture, mut host, _marker) = prompt_host().await;
    for bad in [
        Some("fake password=do-not-print".to_owned()),
        Some("do-not-print\u{1b}]0;title".to_owned()),
        Some("do-not-print\u{202e}".to_owned()),
        Some("do-not-print".repeat(2048)),
        Some("do-not-print\n".repeat(550)),
        None,
    ] {
        host.state.composer.clear();
        submit_draft(&mut host, DRAFT).await;
        fetch(&mut host).await;
        let Content::Request(req) = &panel(&host).content else {
            panic!("request")
        };
        host.finish_mcp_prompt(req.ticket, bad.map(zeroize::Zeroizing::new));
        assert!(host.state.overlay.is_none());
        reply(&mut host).await;
        assert_eq!(host.state.composer.text(), DRAFT);
        assert!(!draw(&mut host).contains("do-not-print"));
        assert!(!host.state.busy);
    }
    assert!(provider.turn_requests().is_empty());
}
