use super::*;
use crossterm::event::{KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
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

async fn open_console(host: &mut Host) {
    for fatal in [false, true, false] {
        host.handle_agent_event(AgentEvent::Error {
            session_id: Some(host.session_id),
            message: "PRIVATE event payload".into(),
            fatal,
        });
    }
    submit_draft(host, "/debug console").await;
    let screen = draw(host);
    assert!(screen.contains("Warning") && screen.contains("Turn error"));
    check_redacted(host, &screen);
}

#[tokio::test]
async fn console_copy_needs_a_highlighted_range_and_returns_only_safe_visible_rows() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    open_console(&mut host).await;
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    draw(&mut host);
    host_key(&mut host, KeyCode::Down, KeyModifiers::SHIFT).await;
    host_key(&mut host, KeyCode::Down, KeyModifiers::SHIFT).await;
    assert!(host.awaiting_confirmation_frame());
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    let screen = draw(&mut host);
    assert!(!host.awaiting_confirmation_frame());
    assert!(
        screen.contains("2 selected") && screen.contains("Ctrl+Y copy"),
        "{screen}"
    );
    let Effect::CopyDebug(token) = copy_key(&mut host, KeyEventKind::Press).pop().unwrap() else {
        panic!("expected selection copy");
    };
    let text = host.state.take_debug_summary(token).unwrap();
    check_redacted(&host, &text);
    let rows: Vec<Vec<_>> = text
        .lines()
        .map(|s| s.split_whitespace().collect())
        .collect();
    assert_eq!(
        rows,
        [vec!["3", "—", "Warning"], vec!["2", "—", "Turn", "error"]]
    );
    assert!(host.state.take_debug_summary(token).is_none());
    assert!(!draw(&mut host).contains(" selected"));
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn console_drag_highlights_only_complete_rows_and_uses_one_reviewed_copy() {
    use MouseEventKind::*;
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.view.mouse_capture = true;
    open_console(&mut host).await;
    let pointer = |kind, row| {
        Event::Mouse(MouseEvent {
            kind,
            column: 8,
            row,
            modifiers: KeyModifiers::NONE,
        })
    };
    let down = Down(MouseButton::Left);
    let drag = Drag(MouseButton::Left);
    let up = Up(MouseButton::Left);
    for (from, to) in [(1, 2), (3, 5), (2, 2)] {
        draw(&mut host);
        host.handle_terminal_event(pointer(down, from)).await;
        host.handle_terminal_event(pointer(drag, to)).await;
        host.handle_terminal_event(pointer(up, to)).await;
        assert!(!draw(&mut host).contains(" selected"));
        assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    }
    host.handle_terminal_event(pointer(down, 4)).await;
    host.handle_terminal_event(pointer(drag, 3)).await;
    assert!(draw(&mut host).contains("Release to select"));
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    host.handle_terminal_event(pointer(up, 3)).await;
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(112, 26)).unwrap();
    host.state.colors.choice = Some(crate::tui::theme::ColorMode::Always);
    terminal
        .draw(|f| crate::tui::render::draw_interactive(f, &mut host.state))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let selection = crate::tui::theme::Theme::default().selection_bg;
    for row in 1..=5 {
        assert_eq!(
            buffer[(4, row)].bg == selection,
            (3..=4).contains(&row),
            "row {row}"
        );
    }
    host.state.colors.choice = Some(crate::tui::theme::ColorMode::Never);
    terminal
        .draw(|f| crate::tui::render::draw_interactive(f, &mut host.state))
        .unwrap();
    for row in 1..=5 {
        for col in [4, 12, 22] {
            assert_eq!(
                terminal.backend().buffer()[(col, row)]
                    .modifier
                    .contains(ratatui::style::Modifier::REVERSED),
                (3..=4).contains(&row),
                "cell {col},{row}"
            );
        }
    }
    for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
        assert!(copy_key(&mut host, kind).is_empty());
    }
    let Effect::CopyDebug(ticket) = copy_key(&mut host, KeyEventKind::Press).pop().unwrap() else {
        panic!("expected drag copy");
    };
    assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
    let mut copied = None;
    host.copy_debug(ticket, async |payload| {
        copied = Some(payload.to_owned());
        Err(std::io::Error::other("PRIVATE clipboard backend failure"))
    })
    .await;
    let text = copied.unwrap();
    check_redacted(&host, &text);
    let rows: Vec<Vec<_>> = text
        .lines()
        .map(|row| row.split_whitespace().collect())
        .collect();
    assert_eq!(
        rows,
        [vec!["2", "—", "Turn", "error"], vec!["1", "—", "Warning"]]
    );
    let status = draw(&mut host);
    assert!(status.contains("Clipboard unavailable.") && !status.contains(" selected"));
    check_redacted(&host, &status);
    assert!(host.state.take_debug_summary(ticket).is_none());
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn console_cannot_copy_a_clipped_row_or_reuse_a_review_after_an_interruption() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for interrupt in [
        "clipped",
        "resize",
        "blur",
        "focus",
        "paste",
        "scroll",
        "tab",
        "delete",
        "editor",
        "archive",
        "owner",
        "workspace",
        "rollover",
        "permission",
        "stale-drag",
    ] {
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;
        open_console(&mut host).await;
        if interrupt == "clipped" {
            host.handle_agent_event(AgentEvent::ContextCompacted {
                session_id,
                summary: "PRIVATE".into(),
                compacted_up_to_message_id: Uuid::new_v4(),
            });
            let screen = fork_picker::draw(&mut host, 36, 7);
            assert!(screen.contains("Context compact") && !screen.contains("Context compacted"));
            host_key(&mut host, KeyCode::Down, KeyModifiers::SHIFT).await;
            assert!(!fork_picker::draw(&mut host, 36, 7).contains(" selected"));
            assert!(copy_key(&mut host, KeyEventKind::Press).is_empty());
            continue;
        }
        host_key(&mut host, KeyCode::Up, KeyModifiers::SHIFT).await;
        assert!(draw(&mut host).contains("1 selected"));
        let Effect::CopyDebug(ticket) = copy_key(&mut host, KeyEventKind::Press).pop().unwrap()
        else {
            panic!("expected selection ticket");
        };
        match interrupt {
            "resize" => {
                host.handle_terminal_event(Event::Resize(100, 20)).await;
            }
            "blur" => {
                host.handle_terminal_event(Event::FocusLost).await;
            }
            "focus" => {
                host.handle_terminal_event(Event::FocusGained).await;
            }
            "paste" => {
                host.handle_terminal_event(Event::Paste("PRIVATE".into()))
                    .await;
            }
            "scroll" => host.state.handle_mouse(MouseEventKind::ScrollDown),
            "tab" => host_key_plain(&mut host, KeyCode::Tab).await,
            "delete" => host_key_plain(&mut host, KeyCode::Delete).await,
            "editor" => host.terminal_action = Some(TerminalAction::Editor { slash: false }),
            "archive" => host
                .runtime
                .repository
                .set_session_archived(session_id, true)
                .unwrap(),
            "owner" => host.state.session_id = Some(Uuid::new_v4()),
            "workspace" => host.state.workspace_root = fixture.workspace.join("other"),
            "rollover" => {
                for _ in 0..81 {
                    host.handle_agent_event(AgentEvent::Error {
                        session_id: Some(session_id),
                        message: "PRIVATE".into(),
                        fatal: false,
                    });
                }
            }
            "permission" => host.state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id,
                action: PermissionAction::Read,
                target: "PRIVATE".into(),
                description: None,
            }),
            "stale-drag" => {
                host.state.view.mouse_capture = false;
                host.handle_terminal_event(Event::Mouse(MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    row: 2,
                    column: 5,
                    modifiers: KeyModifiers::NONE,
                }))
                .await;
            }
            _ => unreachable!(),
        }
        host.copy_debug(ticket, async |_| {
            panic!("stale selection copied on {interrupt}")
        })
        .await;
        assert!(
            host.state.take_debug_summary(ticket).is_none(),
            "{interrupt}"
        );
        assert!(!draw(&mut host).contains(" selected"), "{interrupt}");
        assert!(host.state.composer.is_empty());
    }
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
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
            exit_code: None,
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
            exit_code: None,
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
async fn exact_local_channel_is_a_one_time_non_interactive_status_hint() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    for channel in [
        None,
        Some(""),
        Some("local "),
        Some("Local"),
        Some("PRIVATE"),
    ] {
        let mut host = test_host(&fixture).await;
        host.state
            .debug
            .startup_bar(channel.map(std::ffi::OsStr::new));
        host.state.debug.startup_bar(Some("local".as_ref()));
        assert!(!host.state.debug.local_bar());
        assert!(!host.state.debug.panel);
        assert!(!format!("{:?}", host.state.debug).contains("PRIVATE"));
    }
    let mut host = test_host(&fixture).await;
    let view = host.state.view;
    let compact = fork_picker::draw(&mut host, 44, 18);
    let full = fork_picker::draw(&mut host, 180, 30);
    host.state.debug.startup_bar(Some("local".as_ref()));
    assert!(host.state.debug.local_bar());
    assert!(!host.state.debug.panel);
    assert!(host.state.selectable_chat());
    assert!(host.state.debug.local_label(7).is_none());
    assert_eq!(host.state.debug.local_label(8).as_deref(), Some("  DEBUG"));
    assert_eq!(
        host.state.debug.local_label(12).as_deref(),
        Some("  DEBUG UI")
    );
    host.state.debug.painted(Duration::from_millis(12));
    let label = host.state.debug.local_label(42).unwrap();
    assert_eq!(label, "  DEBUG UI 12ms");
    check_redacted(&host, &label);
    let shown = fork_picker::draw(&mut host, 180, 30);
    assert!(shown.contains(&label));
    assert_eq!(shown.replace(&label, &" ".repeat(label.len())), full);
    assert_eq!(fork_picker::draw(&mut host, 44, 18), compact);
    host.state.present_permission(PermissionRequest {
        id: Uuid::new_v4(),
        session_id: host.session_id,
        action: PermissionAction::Read,
        target: "draft".into(),
        description: None,
    });
    assert!(!fork_picker::draw(&mut host, 180, 30).contains("DEBUG"));
    assert_eq!(host.state.view, view);
    assert!(provider.turn_requests().is_empty());
    provider.shutdown();
}

#[tokio::test]
async fn developer_bar_respects_explicit_toggles_and_session_or_job_transitions() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("PRIVATE answer")]).await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.debug.startup_bar(Some("local".as_ref()));
    host.new_session();
    assert!(host.state.debug.local_bar());
    submit_draft(&mut host, "PRIVATE request").await;
    assert!(host.state.busy && host.state.debug.local_bar());
    assert!(fork_picker::draw(&mut host, 180, 30).contains("DEBUG UI"));
    choose(&mut host, "toggle debug panel").await;
    assert!(!host.state.debug.panel && !host.state.debug.local_bar());
    assert_eq!(next_turn(&mut host).await.reason, TurnStopReason::Completed);
    assert!(!draw(&mut host).contains("DEBUG"));
    host.new_session();
    host.state.debug.startup_bar(Some("local".as_ref()));
    assert!(!host.state.debug.panel && !host.state.debug.local_bar());
    submit_draft(&mut host, "/debug panel").await;
    assert!(host.state.debug.panel && !host.state.debug.local_bar());
    assert!(draw(&mut host).starts_with(" DEBUG"));
    host.new_session();
    assert!(host.state.debug.panel);
    submit_draft(&mut host, "/debug").await;
    host_key_plain(&mut host, KeyCode::Char('p')).await;
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(!host.state.debug.panel && !host.state.debug.local_bar());

    let mut explicit = test_host(&fixture).await;
    submit_draft(&mut explicit, "/debug panel").await;
    submit_draft(&mut explicit, "/debug panel").await;
    explicit.state.debug.startup_bar(Some("local".as_ref()));
    assert!(!explicit.state.debug.panel && !explicit.state.debug.local_bar());

    let mut narrow = test_host(&fixture).await;
    narrow.state.debug.startup_bar(Some("local".as_ref()));
    assert!(fork_picker::draw(&mut narrow, 180, 30).contains("DEBUG UI"));
    assert!(!fork_picker::draw(&mut narrow, 44, 18).contains("DEBUG"));
    submit_draft(&mut narrow, "/debug panel").await;
    assert!(fork_picker::draw(&mut narrow, 44, 18).starts_with(" DEBUG"));
    assert_eq!(provider.turn_requests().len(), 1);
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

#[tokio::test]
async fn plain_debug_copy_key_requires_a_complete_current_overview_and_never_owns_ctrl_c() {
    let provider = MockAnthropic::start().await;
    let fixture = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&fixture).await;
    host.state.session_title = "PRIVATE".to_owned();
    submit_draft(&mut host, "/debug").await;
    let key = |host: &mut Host, modifiers, kind| {
        host.state.handle_key(
            KeyEvent::new_with_kind(KeyCode::Char('c'), modifiers, kind),
            Instant::now(),
        )
    };
    let plain = |host: &mut Host| key(host, KeyModifiers::NONE, KeyEventKind::Press);
    assert!(host.awaiting_confirmation_frame());
    assert!(plain(&mut host).is_empty());
    for (width, height) in [(100, 8), (42, 31), (32, 6)] {
        let frame = fork_picker::draw(&mut host, width, height);
        assert!(!frame.contains("(or c)"));
        assert!(plain(&mut host).is_empty());
    }
    let overview = draw(&mut host);
    assert!(
        overview.contains("Ctrl+Y copy summary (or c)")
            && overview.contains("Share this when reporting an issue")
    );
    assert!(!host.awaiting_confirmation_frame());
    for (mods, kind) in [
        (KeyModifiers::SHIFT, KeyEventKind::Press),
        (KeyModifiers::ALT, KeyEventKind::Press),
        (KeyModifiers::NONE, KeyEventKind::Repeat),
        (KeyModifiers::NONE, KeyEventKind::Release),
    ] {
        assert!(key(&mut host, mods, kind).is_empty());
    }
    let Overlay::Debug(view) = &mut host.state.overlay else {
        panic!("expected debug overview")
    };
    view.check_overview_size(ratatui::layout::Size::new(100, 24));
    assert!(plain(&mut host).is_empty());
    draw(&mut host);
    host.handle_terminal_event(Event::Paste("PRIVATE c".to_owned()))
        .await;
    assert!(plain(&mut host).is_empty());
    draw(&mut host);
    host.handle_agent_event(AgentEvent::Error {
        session_id: Some(host.session_id),
        message: "PRIVATE".into(),
        fatal: false,
    });
    assert!(plain(&mut host).is_empty());
    draw(&mut host);
    let Effect::CopyDebug(ticket) = plain(&mut host).pop().unwrap() else {
        panic!("expected a summary copy")
    };
    assert!(plain(&mut host).is_empty());
    let summary = host.state.take_debug_summary(ticket).unwrap();
    assert!(summary.starts_with("TruongCode diagnostics\n"));
    check_redacted(&host, &summary);
    assert!(host.state.take_debug_summary(ticket).is_none());
    assert!(plain(&mut host).is_empty());
    draw(&mut host);
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(draw(&mut host).contains("Activity console"));
    host_key(&mut host, KeyCode::Down, KeyModifiers::SHIFT).await;
    assert!(draw(&mut host).contains("Ctrl+Y copy"));
    assert!(plain(&mut host).is_empty());
    host_key_plain(&mut host, KeyCode::Tab).await;
    assert!(draw(&mut host).contains("Ctrl+Y copy summary"));
    assert!(key(&mut host, KeyModifiers::CONTROL, KeyEventKind::Press).is_empty());
    assert!(host.state.overlay.is_none());
    provider.shutdown();
}
