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
                    Some("review") if params["arguments"] == json!({"topic":"don't"}) => {
                        "Contraction arrived".to_owned()
                    }
                    Some("review")
                        if params["arguments"]
                            == json!({
                                "topic":"src/O'Neill.rs","style":"Ada's notes","format":""
                            }) =>
                    {
                        "Filename and style arrived".to_owned()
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

fn prompt_press(host: &mut Host, sending: bool) -> Vec<Effect> {
    let key = if sending {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    } else {
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
    };
    host.state.handle_key(key, Instant::now())
}

#[tokio::test]
async fn mcp_search_prompt_uses_complete_graphemes_and_needs_a_new_selection_frame() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    for mini in [false, true] {
        host.state.mini_replay = mini.then_some(20);
        host.state.open_mcp_prompts(Some("demo"));
        host.state.handle_paste("summ👩‍💻e\u{301}");
        host_key_plain(&mut host, KeyCode::Backspace).await;
        assert!(matches!(&panel(&host).content,Content::Browse(list) if list.query=="summ👩‍💻"));
        host_key_plain(&mut host, KeyCode::Backspace).await;
        assert!(matches!(&panel(&host).content,Content::Browse(list) if list.query=="summ"));
        assert!(prompt_press(&mut host, true).is_empty());
        let view = draw(&mut host);
        assert!(
            view.contains("MCP prompts · 1 of 3   Filter › summ▌")
                && view.contains("/demo:summary"),
            "{view}"
        );
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        assert!(draw(&mut host).contains("MCP prompts · 3 of 3   ▌Search MCP prompts"));
        let long = format!("PRIVATE_{}👩‍💻TAIL", "b".repeat(111));
        host.state.handle_paste(&long);
        for width in [120, 46] {
            let view = fork_picker::draw(&mut host, width, 16);
            assert!(
                view.contains("Filter › …") && view.contains("👩‍💻") && view.contains("TAIL▌"),
                "{view}"
            );
            assert!(
                !view.contains("PRIVATE_") && !view.contains("Enter insert"),
                "{view}"
            );
        }
        let short = fork_picker::draw(&mut host, 40, 16);
        assert!(short.contains("Enlarge") && !short.contains("TAIL"));
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        host_type(&mut host, "summ").await;
        assert!(draw(&mut host).contains("Enter insert"));
        host.handle_terminal_event(Event::Resize(90, 21)).await;
        assert!(prompt_press(&mut host, true).is_empty());
        assert!(draw(&mut host).contains("Enter insert"));
        host.handle_terminal_event(Event::FocusLost).await;
        assert!(prompt_press(&mut host, true).is_empty());
        host.handle_terminal_event(Event::FocusGained).await;
        assert!(host.state.composer.is_empty());
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert!(!marker.exists() && provider.turn_requests().is_empty());
    }
    provider.shutdown();
}

#[tokio::test]
async fn mcp_prompt_guard_invalid_filters_survive_catalog_refresh_and_need_repair() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    host.state.open_mcp_prompts(Some("demo"));
    for bad in [
        "X".repeat(crate::tui::paste::MAX_PASTE_BYTES + 1),
        format!("{}東", " ".repeat(125)),
        "\n".into(),
        "\u{202e}".into(),
    ] {
        host.state.handle_paste("rev");
        assert!(draw(&mut host).contains("Enter insert"));
        host.handle_terminal_event(Event::Paste(bad)).await;
        assert!(prompt_press(&mut host, true).is_empty());
        assert!(host.state.composer.is_empty());
        assert!(draw(&mut host).contains("Filter rejected"));
        let mut catalog = mcp_prompt_host::catalog(&host.runtime);
        catalog.reverse();
        assert!(host.state.install_mcp_prompts(catalog));
        assert!(host.sync_prompt_catalog());
        let view = draw(&mut host);
        assert!(
            view.contains("Ctrl+U") && !view.contains("Enter insert"),
            "{view}"
        );
        host_key_plain(&mut host, KeyCode::Backspace).await;
        host.state.handle_paste("summ");
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        let repeat = KeyEvent::new_with_kind(
            KeyCode::Char('u'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Repeat,
        );
        assert!(host.state.handle_key(repeat, Instant::now()).is_empty());
        assert!(draw(&mut host).contains("Filter rejected"));
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
        host_key_plain(&mut host, KeyCode::Enter).await;
        assert!(host.state.composer.is_empty());
        let query = "🦊".repeat(128);
        host.state.handle_paste(&query);
        assert!(matches!(&panel(&host).content,Content::Browse(list) if list.query==query));
        host_key_plain(&mut host, KeyCode::Char('X')).await;
        assert!(draw(&mut host).contains("Filter rejected"));
        host_key(&mut host, KeyCode::Char('u'), KeyModifiers::CONTROL).await;
    }
    host.state.handle_paste("summ");
    assert!(draw(&mut host).contains("/demo:summary"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/demo:summary ");
    assert!(!marker.exists() && provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_guard_paste_cannot_fetch_or_send_even_after_redraw() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    for (index, pasted) in [
        String::new(),
        "ignored paste".into(),
        "X".repeat(crate::tui::paste::MAX_PASTE_BYTES + 1),
    ]
    .into_iter()
    .enumerate()
    {
        if index == 0 {
            submit_draft(&mut host, DRAFT).await;
        } else {
            host_key_plain(&mut host, KeyCode::Enter).await;
        }
        for sending in [false, true] {
            let shortcut = if sending {
                "Enter send all"
            } else {
                "Ctrl+Y fetch"
            };
            if sending {
                fetch(&mut host).await;
                reply(&mut host).await;
            }
            assert!(draw(&mut host).contains(shortcut));
            host.handle_terminal_event(Event::Paste(pasted.clone()))
                .await;
            assert!(prompt_press(&mut host, sending).is_empty());
            host.handle_terminal_event(Event::Resize(92, 19)).await;
            let blocked = draw(&mut host);
            assert!(
                blocked.contains("Paste ignored") && !blocked.contains(shortcut),
                "{blocked}"
            );
            assert!(prompt_press(&mut host, sending).is_empty());
            host_key_plain(&mut host, KeyCode::Esc).await;
            assert_eq!(host.state.composer.text(), DRAFT);
            if !sending {
                host_key_plain(&mut host, KeyCode::Enter).await;
            }
        }
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "3");
    assert!(provider.turn_requests().is_empty() && !host.state.busy);
}

#[tokio::test]
async fn mcp_prompt_guard_focus_invalidates_browse_request_and_preview() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    host.state.open_mcp_prompts(Some("demo"));
    host.state.handle_paste("review");
    assert!(draw(&mut host).contains("Enter insert"));
    host.handle_terminal_event(Event::Paste(String::new()))
        .await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.composer.is_empty());
    assert!(draw(&mut host).contains("Enter insert"));
    host.handle_terminal_event(Event::FocusLost).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.composer.is_empty());
    host.handle_terminal_event(Event::FocusGained).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.composer.is_empty());
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert_eq!(host.state.composer.text(), "/demo:review ");
    host_type(&mut host, "brief").await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    for sending in [false, true] {
        let hint = if sending {
            "Enter send all"
        } else {
            "Ctrl+Y fetch"
        };
        assert!(draw(&mut host).contains(hint));
        host.handle_terminal_event(Event::FocusLost).await;
        assert!(prompt_press(&mut host, sending).is_empty());
        assert!(!draw(&mut host).contains(hint));
        host.handle_terminal_event(Event::FocusGained).await;
        assert!(prompt_press(&mut host, sending).is_empty());
        if !sending {
            fetch(&mut host).await;
            reply(&mut host).await;
        }
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "1");
    assert!(provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_guard_never_inserts_a_clipped_or_superseded_command() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    let mut catalog = mcp_prompt_host::catalog(&host.runtime);
    catalog.truncate(1);
    let command = format!("demo:{}", "x".repeat(110));
    Arc::make_mut(&mut catalog[0].info).command = command.clone();
    assert!(host.state.install_mcp_prompts(catalog));
    host.state.open_mcp_prompts(Some("demo"));
    let view = fork_picker::draw(&mut host, 58, 18);
    assert!(
        view.contains("Enlarge") && !view.contains("Enter insert"),
        "{view}"
    );
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(host.state.composer.is_empty());
    let full = fork_picker::draw(&mut host, 150, 18);
    assert!(
        full.contains(&command) && full.contains("Enter insert"),
        "{full}"
    );
    // The visible binding no longer belongs to this live catalog. A
    // physical Enter may repaint the server's choices, never insert one.
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )))
    .await;
    assert!(host.state.composer.is_empty());
    let updated = draw(&mut host);
    assert!(updated.contains("/demo:review") && !updated.contains(&command));
    assert!(!marker.exists() && provider.turn_requests().is_empty());
}

#[tokio::test]
async fn mcp_prompt_guard_only_a_current_confirmed_action_can_cross_the_host() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    submit_draft(&mut host, DRAFT).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(draw(&mut host).contains("Ctrl+Y fetch"));
    let Content::Request(request) = &panel(&host).content else {
        panic!()
    };
    let ticket = request.ticket;
    host.execute_effect(Effect::FetchMcpPrompt(ticket)).await;
    assert!(!marker.exists());
    assert!(matches!(&panel(&host).content, Content::Request(req) if req.phase == Phase::Confirm));
    if let Overlay::McpPrompt(menu) = &mut host.state.overlay {
        menu.check_screen(ratatui::layout::Size::new(101, 22));
    }
    assert!(prompt_press(&mut host, false).is_empty());
    assert!(host.awaiting_confirmation_frame());
    draw(&mut host);
    assert_eq!(
        prompt_press(&mut host, false),
        [Effect::FetchMcpPrompt(ticket)]
    );
    assert!(prompt_press(&mut host, false).is_empty());
    host.handle_terminal_event(Event::Resize(102, 22)).await;
    draw(&mut host);
    host.execute_effect(Effect::FetchMcpPrompt(ticket)).await;
    assert!(!marker.exists());
    assert!(matches!(&panel(&host).content, Content::Request(req) if req.phase == Phase::Confirm));
    fetch(&mut host).await;
    reply(&mut host).await;
    assert!(draw(&mut host).contains("Enter send all"));
    host.execute_effect(Effect::SendMcpPrompt(ticket)).await;
    assert!(provider.turn_requests().is_empty() && !host.state.busy);
    assert_eq!(
        prompt_press(&mut host, true),
        [Effect::SendMcpPrompt(ticket)]
    );
    assert!(prompt_press(&mut host, true).is_empty());
    host.handle_terminal_event(Event::Paste("other".into()))
        .await;
    host.execute_effect(Effect::SendMcpPrompt(ticket)).await;
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "1");
    assert!(provider.turn_requests().is_empty() && !host.state.busy);
    assert_eq!(host.state.composer.text(), DRAFT);
}

#[tokio::test]
async fn mcp_prompt_guard_does_not_insert_after_workspace_change() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    host.state.open_mcp_prompts(Some("demo"));
    assert!(draw(&mut host).contains("Enter insert"));
    host.state.workspace_root.push("stale");
    host.handle_terminal_event(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )))
    .await;
    assert!(host.state.composer.is_empty() && host.state.overlay.is_none());
    assert!(!marker.exists() && provider.turn_requests().is_empty());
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
async fn mcp_reviewed_words_preserve_contractions_and_quoted_filenames_at_the_server() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    for (draft, answer) in [
        ("/demo:review don't", "Contraction arrived"),
        (
            r#"/demo:review src/O'Neill.rs "Ada's notes" ''"#,
            "Filename and style arrived",
        ),
    ] {
        host.state.composer.clear();
        submit_draft(&mut host, draft).await;
        fetch(&mut host).await;
        reply(&mut host).await;
        let view = draw(&mut host);
        assert!(
            view.contains(answer) && view.contains("Enter send all"),
            "{view}"
        );
        host_key_plain(&mut host, KeyCode::Esc).await;
        assert_eq!(host.state.composer.text(), draft);
    }
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "2");
    assert!(provider.turn_requests().is_empty() && !host.state.busy);
}

#[tokio::test]
async fn mcp_reviewed_words_reject_dangling_openers_even_after_apostrophes() {
    let (provider, _fixture, mut host, marker) = prompt_host().await;
    for draft in [
        "/demo:review don't 'unfinished",
        "/demo:review src/O'Neill.rs '",
        r#"/demo:review odd"word "unfinished"#,
        r#"/demo:review "incomplete"tail"#,
        "/demo:review 'x'y",
    ] {
        host.state.composer.clear();
        submit_draft(&mut host, draft).await;
        assert!(host.state.overlay.is_none(), "{draft}");
        assert_eq!(host.state.composer.text(), draft);
        assert!(host.state.take_direct_prompt().is_none());
        assert!(!host.state.busy && !marker.exists() && provider.turn_requests().is_empty());
    }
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
