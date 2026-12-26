use super::*;
use crossterm::event::{KeyEventKind, MouseEventKind};
use opencode_core::{PermissionAction, PermissionRequest, TokenUsage};

fn draw(host: &mut Host) -> String {
    fork_picker::draw(host, 112, 26)
}

fn copy_key(host: &mut Host, kind: KeyEventKind) -> Vec<Effect> {
    host.state.handle_key(
        KeyEvent::new_with_kind(KeyCode::Char('y'), KeyModifiers::CONTROL, kind),
        Instant::now(),
    )
}

fn ticket(host: &mut Host) -> Uuid {
    assert!(draw(host).contains("Ctrl+Y copy summary"));
    let Effect::CopyDebug(token) = copy_key(host, KeyEventKind::Press).pop().unwrap() else {
        panic!("expected copy of the reviewed summary");
    };
    token
}

async fn choose(host: &mut Host, query: &str) {
    host_key(host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host_type(host, query).await;
    host_key_plain(host, KeyCode::Enter).await;
}

fn check_redacted(host: &Host, output: &str) {
    for forbidden in [
        "PRIVATE",
        "test-model",
        "https://",
        host.runtime.workspace_key.as_str(),
        &host.session_id.to_string(),
        "\u{1b}",
    ] {
        assert!(
            !output.contains(forbidden),
            "leaked {forbidden:?} in {output}"
        );
    }
}

#[tokio::test]
async fn diagnostics_separate_cancelled_tools_without_recording_content() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    for cancelled in [true, false] {
        let message_id = Uuid::new_v4();
        host.handle_agent_event(AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: "PRIVATE id".into(),
            name: "PRIVATE tool".into(),
            arguments: json!({}),
        });
        host.handle_agent_event(AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "PRIVATE id".into(),
            name: "PRIVATE tool".into(),
            output: "Cancelled by user".into(),
            is_error: true,
            cancelled,
            truncated: false,
            diff: None,
            images: vec![],
        });
    }
    submit_draft(&mut host, "/debug").await;
    let screen = draw(&mut host);
    assert!(
        screen.contains("2 started · 1 failed · 1 cancelled"),
        "{screen}"
    );
    check_redacted(&host, &screen);
    host_key_plain(&mut host, KeyCode::Tab).await;
    let console = draw(&mut host);
    assert!(
        console.contains("Tool failed") && console.contains("Tool cancelled"),
        "{console}"
    );
    assert!(!console.contains("Cancelled by user"));
    check_redacted(&host, &console);
    provider.shutdown();
}

#[tokio::test]
async fn overview_and_copy_are_allowlisted_and_the_console_ignores_foreign_events() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let session_id = host.session_id;
    host.state.workspace_name = "PRIVATE workspace".into();
    host.state.session_title = "PRIVATE title".into();
    host.state.catalog_models[0].provider = "PRIVATE profile".into();
    host.state.active_agent = Some("PRIVATE agent".into());
    host.state
        .transcript
        .push(crate::tui::state::TranscriptEntry::User {
            text: "PRIVATE prompt".into(),
        });
    let message_id = Uuid::new_v4();
    for event in [
        AgentEvent::TextDelta {
            session_id,
            message_id,
            delta: "PRIVATE reply".into(),
        },
        AgentEvent::ReasoningDelta {
            session_id,
            message_id,
            delta: "PRIVATE reasoning".into(),
        },
        AgentEvent::ToolCallStarted {
            session_id,
            message_id,
            call_id: "PRIVATE id".into(),
            name: "PRIVATE plugin".into(),
            arguments: json!({"url":"https://PRIVATE/path","key":"PRIVATE credential"}),
        },
        AgentEvent::ToolCallCompleted {
            session_id,
            message_id,
            call_id: "PRIVATE id".into(),
            name: "PRIVATE plugin".into(),
            output: "\x1b]52;PRIVATE payload".into(),
            is_error: true,
            cancelled: false,
            truncated: false,
            diff: Some("PRIVATE diff".into()),
            images: vec![],
        },
        AgentEvent::StepFinished {
            session_id,
            message_id,
            model_id: "PRIVATE model".into(),
            step: 1,
            usage: TokenUsage {
                input_tokens: 127,
                output_tokens: 9,
                ..Default::default()
            },
            cost_usd: 1.0,
        },
        AgentEvent::Error {
            session_id: Some(session_id),
            message: "PRIVATE error".into(),
            fatal: false,
        },
        AgentEvent::Error {
            session_id: Some(Uuid::new_v4()),
            message: "PRIVATE foreign".into(),
            fatal: true,
        },
    ] {
        host.handle_agent_event(event);
    }
    submit_draft(&mut host, "/debug").await;
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    let screen = draw(&mut host);
    check_redacted(&host, &screen);
    assert!(
        screen.contains("112 × 26 cells") && screen.contains("127 in · 9 out"),
        "{screen}"
    );
    assert!(screen.contains("1 started · 1 failed"));
    assert!(copy_key(&mut host, KeyEventKind::Repeat).is_empty());
    let token = ticket(&mut host);
    let text = host.state.take_debug_summary(token).unwrap();
    check_redacted(&host, &text);
    assert!(text.contains("TruongCode diagnostics") && text.contains("127 in · 9 out"));
    assert!(host.state.take_debug_summary(token).is_none());
    host_key_plain(&mut host, KeyCode::Tab).await;
    let console = draw(&mut host);
    check_redacted(&host, &console);
    assert!(console.contains("Tool failed") && console.contains("Warning"));
    assert!(!console.contains("Turn error"));
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn palette_and_panel_preserve_the_active_turn_draft_cursor_and_pending_files() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("PRIVATE answer")]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "PRIVATE request").await;
    assert!(host.state.busy);
    choose(&mut host, "view debug info").await;
    assert!(draw(&mut host).contains("running"));
    host.execute_effect(Effect::NewSession).await;
    assert!(host.active_job.is_some());
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    let screen = draw(&mut host);
    check_redacted(&host, &screen);
    assert!(
        screen.contains("anthropic ready") && screen.contains("idle"),
        "{screen}"
    );
    let token = ticket(&mut host);
    let summary = host.state.take_debug_summary(token).unwrap();
    for key in ["Job duration", "First response"] {
        let row = summary.lines().find(|line| line.starts_with(key)).unwrap();
        assert!(row.ends_with(" ms"), "{row}");
    }
    host_key_plain(&mut host, KeyCode::Esc).await;
    fixture.write_workspace_file("PRIVATE.pdf", "%PDF-1.7\noriginal\n%%EOF");
    submit_draft(&mut host, "/attach PRIVATE.pdf").await;
    host.state.composer.set_text("PRIVATE unsent λ");
    host.state.composer.move_left();
    let cursor = host.state.composer.cursor();

    choose(&mut host, "toggle debug panel").await;
    assert!(host.state.debug.panel);
    let panel = draw(&mut host);
    assert!(panel.starts_with(" DEBUG"));
    check_redacted(&host, &panel.chars().take(112).collect::<String>());
    choose(&mut host, "toggle activity console").await;
    let screen = draw(&mut host);
    check_redacted(&host, &screen);
    assert!(screen.contains("First response") && screen.contains("Turn finished"));
    host.state.handle_paste("PRIVATE paste");
    host_key_plain(&mut host, KeyCode::Char('p')).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(!host.state.debug.panel);
    assert_eq!(host.state.composer.text(), "PRIVATE unsent λ");
    assert_eq!(host.state.composer.cursor(), cursor);
    assert!(host.state.has_files());
    assert_eq!(provider.turn_requests().len(), 1);
    provider.shutdown();
}

#[tokio::test]
async fn console_is_bounded_scrollable_clearable_and_resets_when_chats_change() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    let retry = AgentEvent::ProviderRetry {
        session_id: host.session_id,
        message_id: Uuid::new_v4(),
        attempt: 1,
        delay_ms: 250,
        status: Some(429),
    };
    for _ in 0..100 {
        host.handle_agent_event(retry.clone());
    }
    submit_draft(&mut host, "/debug console").await;
    let compact = |host: &mut Host| fork_picker::draw(host, 76, 12);
    let top = compact(&mut host);
    assert!(top.contains("1–8 / 80") && top.contains(" 100 "), "{top}");
    host_key_plain(&mut host, KeyCode::PageDown).await;
    assert!(compact(&mut host).contains("9–16 / 80"));
    host.handle_agent_event(retry.clone());
    assert!(compact(&mut host).contains("10–17 / 80"));
    host.state.handle_mouse(MouseEventKind::ScrollUp);
    assert!(!compact(&mut host).contains("10–17 / 80"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(compact(&mut host).contains("73–80 / 80"));
    host_key_plain(&mut host, KeyCode::Home).await;
    assert!(compact(&mut host).contains("1–8 / 80"));
    host_key_plain(&mut host, KeyCode::Delete).await;
    assert!(compact(&mut host).contains("No activity"));
    host.handle_agent_event(retry);
    assert!(compact(&mut host).contains("Provider retry"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.new_session();
    submit_draft(&mut host, "/debug console").await;
    assert!(draw(&mut host).contains("No activity"));
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn stale_copies_resize_paste_and_priority_prompts_cannot_forward_data() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for interrupt in [
        "paste",
        "resize",
        "closed",
        "permission",
        "question",
        "secret",
        "session",
    ] {
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;
        submit_draft(&mut host, "/debug").await;
        let stale = ticket(&mut host);
        match interrupt {
            "paste" => host.state.handle_paste("PRIVATE"),
            "resize" => {
                assert!(fork_picker::draw(&mut host, 24, 5).contains("Resize to view debug"));
                assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
            }
            "closed" => host_key_plain(&mut host, KeyCode::Esc).await,
            "session" => host.new_session(),
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id,
                action: PermissionAction::Read,
                target: "PRIVATE".into(),
                description: None,
            }),
            "question" => host.state.present_question(PendingQuestion {
                mcp: None,
                id: Uuid::new_v4(),
                session_id,
                call_id: "ask".into(),
                created_at: 1,
                questions: vec![crate::questions::QuestionPrompt {
                    question: "Which?".into(),
                    header: None,
                    options: vec![],
                    multiple: false,
                    custom: true,
                }],
            }),
            "secret" => host.state.present_secret_request(PendingSecretRequest {
                id: Uuid::new_v4(),
                session_id,
                call_id: "key".into(),
                created_at: 1,
                name: "PRIVATE_KEY".into(),
                scope: EnvSecretScope::Project,
                reason: None,
            }),
            _ => unreachable!(),
        }
        assert!(
            host.state.take_debug_summary(stale).is_none(),
            "{interrupt}"
        );
        if matches!(interrupt, "permission" | "question" | "secret") {
            assert!(!matches!(host.state.overlay, Overlay::Debug(_)));
            host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
            assert!(host.state.overlay.is_none());
            assert!(!host.state.prompt_available());
        }
        assert!(host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn invalid_debug_arguments_remain_local_and_project_commands_keep_slash_precedence() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    submit_draft(&mut host, "/debug panel").await;
    assert!(host.state.debug.panel);
    submit_draft(&mut host, "/debug something PRIVATE").await;
    assert_eq!(host.state.composer.text(), "/debug something PRIVATE");
    assert!(host.state.overlay.is_none());
    fixture.write_command(
        "debug",
        "---\ndescription: local command\n---\nProject debug guide",
    );
    let mut custom = test_host(&fixture).await;
    submit_draft(&mut custom, "/debug").await;
    assert_eq!(custom.state.composer.text().trim(), "Project debug guide");
    choose(&mut custom, "view debug info").await;
    assert!(draw(&mut custom).contains("Debug info"));
    assert_eq!(custom.state.composer.text().trim(), "Project debug guide");
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}
