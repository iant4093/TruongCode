use super::*;
use crate::tui::aside::{Menu, Phase};
use crossterm::event::KeyEventKind;

fn menu(host: &Host) -> &Menu {
    host.state
        .displayed_aside()
        .unwrap_or_else(|| panic!("expected side question: {:?}", host.state.overlay))
}

fn draw(host: &mut Host) -> String {
    super::fork_picker::draw(host, 102, 32)
}

async fn approve(host: &mut Host) {
    host_key(host, KeyCode::Char('y'), KeyModifiers::CONTROL).await;
}

async fn reply(host: &mut Host) {
    let message = tokio::time::timeout(Duration::from_secs(8), host.bg_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(message, Background::Aside(_)));
    host.handle_background(message).await;
}

fn usage(host: &Host) -> opencode_storage::stats::Usage {
    opencode_storage::stats::read_stats(
        &crate::runtime::database_path(&host.runtime.loaded.paths),
        Some(&host.runtime.workspace_key),
        0,
        i64::MAX,
    )
    .unwrap()
    .usage
}

fn sent(host: &Host) -> usize {
    host.runtime
        .repository
        .load_messages(host.session_id)
        .unwrap()
        .len()
}

#[tokio::test]
async fn reviewed_side_question_sends_text_once_without_tools_history_or_hidden_context() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("A private side answer")]).await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.transcript.extend([
        TranscriptEntry::User {
            text: "before summary".into(),
        },
        TranscriptEntry::Compaction {
            summary: "private summary".into(),
        },
        TranscriptEntry::User {
            text: "seen question".into(),
        },
        TranscriptEntry::Assistant {
            message_id: Uuid::new_v4(),
            text: "seen answer".into(),
        },
        TranscriptEntry::Reasoning {
            message_id: Uuid::new_v4(),
            text: "hidden reason".into(),
        },
        TranscriptEntry::User {
            text: "[PDF: confidential.pdf]".into(),
        },
        TranscriptEntry::User {
            text: "tui-test-key".into(),
        },
        TranscriptEntry::User {
            text: "<background-result>hidden-job</background-result>".into(),
        },
        TranscriptEntry::Notice {
            kind: NoticeKind::Warning,
            text: "hidden notice".into(),
        },
    ]);
    let original = host.state.transcript.len();
    let row = host
        .runtime
        .repository
        .get_session(host.session_id)
        .unwrap();
    submit_draft(&mut host, "/btw clarify this").await;
    approve(&mut host).await;
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(provider.turn_requests().is_empty());
    let screen = draw(&mut host);
    for label in [
        "Review side question",
        "model costs",
        "1024",
        "test-model",
        "2 chat excerpts",
        "seen question",
        "seen answer",
        "clarify this",
        "Ctrl+Y",
    ] {
        assert!(screen.contains(label), "{label}: {screen}");
    }
    let hidden = [
        "before summary",
        "private summary",
        "hidden reason",
        "confidential.pdf",
        "tui-test-key",
        "hidden-job",
        "hidden notice",
    ];
    for text in hidden {
        assert!(!screen.contains(text));
    }
    assert!(!format!("{:?}", host.state.overlay).contains("clarify this"));
    let repeated = KeyEvent::new_with_kind(
        KeyCode::Char('y'),
        KeyModifiers::CONTROL,
        KeyEventKind::Repeat,
    );
    host.handle_terminal_event(Event::Key(repeated)).await;
    host.state.handle_paste("y\r\n");
    host_key_plain(&mut host, KeyCode::Char('y')).await;
    assert!(provider.turn_requests().is_empty());
    let ticket = host
        .state
        .handle_key(
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
            Instant::now(),
        )
        .pop()
        .unwrap();
    host.execute_effect(ticket.clone()).await;
    host.execute_effect(ticket).await;
    assert!(matches!(menu(&host).phase, Phase::Waiting(..)));
    reply(&mut host).await;
    let screen = draw(&mut host);
    assert!(screen.contains("A private side answer"), "{screen}");
    assert!(!format!("{:?}", host.state.overlay).contains("private side answer"));
    let requests = provider.turn_requests();
    assert_eq!(requests.len(), 1);
    let body = &requests[0];
    for text in hidden {
        assert!(!body.contains(text));
    }
    for text in ["seen question", "seen answer", "clarify this"] {
        assert!(body.contains(text));
    }
    let payload: serde_json::Value = serde_json::from_str(body).unwrap();
    assert!(payload
        .get("tools")
        .is_none_or(|v| v.as_array().unwrap().is_empty()));
    assert_eq!(payload["messages"].as_array().unwrap().len(), 1);
    assert_eq!(payload["max_tokens"], 1024);
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert!(host.state.overlay.is_none());
    assert!(host.state.composer.is_empty() && host.state.composer.history().is_empty());
    assert_eq!(host.state.transcript.len(), original);
    assert_eq!(sent(&host), 0);
    assert_eq!(
        host.runtime
            .repository
            .get_session(host.session_id)
            .unwrap(),
        row
    );
    let totals = usage(&host);
    assert_eq!((totals.steps, totals.titles, totals.compactions), (0, 0, 0));
    assert_eq!((totals.input_tokens, totals.output_tokens), (12, 5));
    assert!(totals.cost_usd > 0.0);
    provider.shutdown();
}

#[tokio::test]
async fn palette_side_question_keeps_the_draft_and_attachments_and_can_omit_the_chat() {
    let provider = MockAnthropic::start_scripted(vec![text_sse("答")]).await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_workspace_file("keep.pdf", "%PDF-1.7\nprivate body\n%%EOF");
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/attach keep.pdf").await;
    assert!(host.state.has_files());
    host.state.composer.set_text("unsent draft");
    host.state.transcript.push(TranscriptEntry::User {
        text: "chat to omit".into(),
    });
    host_key(&mut host, KeyCode::Char('p'), KeyModifiers::CONTROL).await;
    host.state.handle_paste("btw");
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("Side question"));
    host.state.handle_paste("Unicode αβ");
    host_key_plain(&mut host, KeyCode::Left).await;
    host_key_plain(&mut host, KeyCode::Backspace).await;
    host_key_plain(&mut host, KeyCode::Char('問')).await;
    assert!(draw(&mut host).contains("Unicode 問"));
    host_key_plain(&mut host, KeyCode::Enter).await;
    assert!(draw(&mut host).contains("chat to omit"));
    host_key_plain(&mut host, KeyCode::Tab).await;
    approve(&mut host).await;
    assert!(provider.turn_requests().is_empty());
    let screen = draw(&mut host);
    assert!(screen.contains("0 chat excerpts") && !screen.contains("chat to omit"));
    approve(&mut host).await;
    reply(&mut host).await;
    let body = &provider.turn_requests()[0];
    assert!(body.contains("Unicode 問β"));
    for text in ["unsent draft", "private body", "keep.pdf", "chat to omit"] {
        assert!(!body.contains(text));
    }
    assert!(draw(&mut host).contains("答"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "unsent draft");
    assert!(host.state.has_files());
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn jumping_to_the_end_or_resizing_cannot_skip_the_charge_and_context_review() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    host.state.transcript.push(TranscriptEntry::User {
        text: "long input ".repeat(180),
    });
    submit_draft(&mut host, "/btw review a long chat").await;
    let paint = |host: &mut Host| super::fork_picker::draw(host, 64, 15);
    assert!(super::fork_picker::draw(&mut host, 30, 8).contains("Resize"));
    approve(&mut host).await;
    assert!(paint(&mut host).contains("PgDn to review"));
    host_key_plain(&mut host, KeyCode::End).await;
    assert!(paint(&mut host).contains("Home to review"));
    approve(&mut host).await;
    assert!(provider.turn_requests().is_empty());
    host_key_plain(&mut host, KeyCode::Home).await;
    paint(&mut host);
    for _ in 0..32 {
        if menu(&host).paint.complete {
            break;
        }
        host_key_plain(&mut host, KeyCode::PageDown).await;
        paint(&mut host);
    }
    assert!(menu(&host).paint.complete);
    host.handle_terminal_event(Event::Resize(65, 15)).await;
    approve(&mut host).await;
    assert!(super::fork_picker::draw(&mut host, 65, 15).contains("PgDn to review"));
    assert!(provider.turn_requests().is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    assert_eq!(host.state.composer.text(), "/btw review a long chat");
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn side_questions_cannot_be_sent_by_startup_auto_custom_commands_or_a_worker() {
    let provider = MockAnthropic::start().await;
    let f = TuiFixture::new(&provider.base_url);
    f.write_command(
        "bTw",
        "---\ndescription: injected\n---\nprivate custom body",
    );
    let mut host = test_host(&f).await;
    assert_eq!(
        host.state
            .commands
            .iter()
            .filter(|c| c.name.eq_ignore_ascii_case("btw"))
            .count(),
        1
    );
    host.submit_initial("/btw side effect").await;
    assert!(host.state.overlay.is_none());
    host.state.auto_approve = true;
    submit_draft(&mut host, "/btw more").await;
    assert!(host.state.displayed_aside().is_none());
    host.state.auto_approve = false;
    host.state.composer.clear();
    host.state.close_overlay();
    host.state.worker_parent = Some(Uuid::new_v4());
    submit_draft(&mut host, "/btw worker").await;
    assert!(host.state.displayed_aside().is_none());
    host.state.worker_parent = None;
    host.state.composer.clear();
    host.state.close_overlay();
    host.state.busy = true;
    submit_draft(&mut host, "/btw busy").await;
    assert!(host.state.displayed_aside().is_none());
    assert_eq!(host.state.composer.text(), "/btw busy");
    assert!(provider.turn_requests().is_empty());
    assert_eq!(sent(&host), 0);
    provider.shutdown();
}

#[tokio::test]
async fn stale_context_policy_owner_and_newly_protected_values_revoke_the_approval() {
    use opencode_core::{PermissionAction, PermissionEffect, PermissionRule, PermissionScope};
    let provider = MockAnthropic::start().await;
    for attempt in 0..6 {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        let id = host.session_id;
        host.state.transcript.push(TranscriptEntry::User {
            text: "prior visible question".into(),
        });
        submit_draft(&mut host, "/btw private-aside-value").await;
        assert!(draw(&mut host).contains("Ctrl+Y"));
        let ticket = host
            .state
            .handle_key(
                KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
                Instant::now(),
            )
            .pop()
            .unwrap();
        match attempt {
            0 => host.state.transcript.push(TranscriptEntry::User {
                text: "changed".into(),
            }),
            1 => host
                .runtime
                .permission_engine
                .add_rule(PermissionRule {
                    action: PermissionAction::Subagent,
                    pattern: "aside:**".into(),
                    effect: PermissionEffect::Deny,
                    scope: PermissionScope::Project,
                })
                .unwrap(),
            2 => {
                host.runtime
                    .repository
                    .update_session_title(id, "external change")
                    .unwrap();
            }
            3 => host.state.session_id = Some(Uuid::new_v4()),
            4 => f
                .paths
                .auth_store()
                .save_api_key("anthropic", "private-aside-value")
                .unwrap(),
            _ => f.write_global_config("[permissions]\nsubagent = \"deny\"\n"),
        }
        host.execute_effect(ticket.clone()).await;
        host.state.session_id = Some(id);
        host.execute_effect(ticket).await;
        let screen = draw(&mut host);
        assert!(screen.contains("unavailable"), "{attempt} {screen}");
        assert!(!screen.contains("private-aside-value"));
        assert_eq!(sent(&host), 0);
        assert!(provider.turn_requests().is_empty(), "{attempt}");
    }
    provider.shutdown();
}

#[tokio::test]
async fn blocked_or_protected_questions_and_untrusted_provider_output_never_leak() {
    let provider = MockAnthropic::start_scripted(vec![
        text_sse("private part tui-test-key"),
        tool_use_sse(
            "tool-request",
            "write",
            &serde_json::json!({"file_path":"unexpected.txt","content":"never written"}),
        ),
        text_sse("truncated private text").replace("end_turn", "max_tokens"),
    ])
    .await;
    let f = TuiFixture::new(&provider.base_url);
    let mut host = test_host(&f).await;
    submit_draft(&mut host, "/btw tui-test-key").await;
    let screen = draw(&mut host);
    assert!(screen.contains("unavailable") && !screen.contains("tui-test-key"));
    assert!(provider.turn_requests().is_empty());
    host_key_plain(&mut host, KeyCode::Esc).await;
    host.state.composer.clear();
    for _ in 0..3 {
        submit_draft(&mut host, "/btw safe").await;
        assert!(draw(&mut host).contains("Ctrl+Y"));
        approve(&mut host).await;
        reply(&mut host).await;
        let screen = draw(&mut host);
        assert!(screen.contains("unavailable"), "{screen}");
        for hidden in [
            "tui-test-key",
            "private part",
            "never written",
            "unexpected.txt",
            "truncated private text",
        ] {
            assert!(!screen.contains(hidden));
        }
        host_key_plain(&mut host, KeyCode::Esc).await;
    }
    assert!(!f.workspace.join("unexpected.txt").exists());
    assert_eq!(sent(&host), 0);
    assert_eq!(provider.turn_requests().len(), 3);
    f.write_global_config("[permissions]\nsubagent = \"deny\"\n");
    let mut blocked = test_host(&f).await;
    submit_draft(&mut blocked, "/btw blocked").await;
    assert!(draw(&mut blocked).contains("permission policy"));
    assert_eq!(provider.turn_requests().len(), 3);
    provider.shutdown();
}

struct Hanging {
    polled: Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl opencode_core::Provider for Hanging {
    fn name(&self) -> &str {
        "anthropic"
    }

    async fn stream(
        &self,
        request: opencode_core::CompletionRequest,
    ) -> Result<opencode_core::ProviderStream, opencode_core::ProviderError> {
        use opencode_core::{StreamChunk, TokenUsage};
        assert!(request.tools.is_empty());
        assert!(request.prompt_cache_breakpoints.is_empty());
        assert_eq!(request.messages.len(), 1);
        let chunks = futures::stream::iter([
            Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: 73,
                ..Default::default()
            })),
            Ok(StreamChunk::ProviderCharge { usd: 0.123 }),
            Ok(StreamChunk::TextDelta(
                "never render a partial answer".into(),
            )),
        ]);
        let polled = Arc::clone(&self.polled);
        Ok(Box::pin(chunks.chain(futures::stream::poll_fn(
            move |_| {
                polled.store(true, std::sync::atomic::Ordering::SeqCst);
                std::task::Poll::Pending
            },
        ))))
    }
}

#[tokio::test]
async fn cancelling_an_inflight_side_request_finalizes_usage_once_and_discards_partial_text() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let endpoint = MockAnthropic::start().await;
    let f = TuiFixture::new(&endpoint.base_url);
    let mut runtime = Runtime::build(f.options().runtime_options()).await.unwrap();
    let polled = Arc::new(AtomicBool::new(false));
    runtime.provider = Arc::new(Hanging {
        polled: Arc::clone(&polled),
    });
    let mut host = Host::new(runtime, f.options()).unwrap();
    submit_draft(&mut host, "/btw please stop").await;
    assert!(draw(&mut host).contains("Ctrl+Y"));
    approve(&mut host).await;
    tokio::time::timeout(Duration::from_secs(4), async {
        while !polled.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let screen = draw(&mut host);
    assert!(screen.contains("Esc Cancel request") && !screen.contains("partial answer"));
    host_key_plain(&mut host, KeyCode::Esc).await;
    tokio::time::timeout(Duration::from_secs(4), async {
        while usage(&host).input_tokens == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(host.state.overlay.is_none());
    assert!(!host.state.busy);
    assert!(!draw(&mut host).contains("partial answer"));
    let totals = usage(&host);
    assert_eq!(totals.input_tokens, 73);
    assert_eq!(totals.cost_usd, 0.123);
    assert_eq!(totals.steps, 0);
    assert_eq!(sent(&host), 0);
    assert!(endpoint.turn_requests().is_empty());
    endpoint.shutdown();
}

#[tokio::test]
async fn key_rotation_or_stale_session_while_waiting_cannot_disclose_a_late_answer() {
    let provider = MockAnthropic::start_scripted(vec![
        text_sse("old tui-test-key"),
        text_sse("freshly_saved_value"),
        text_sse("stale private response"),
    ])
    .await;
    for attempt in 0..3 {
        let f = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&f).await;
        submit_draft(&mut host, "/btw check this").await;
        assert!(draw(&mut host).contains("Ctrl+Y"));
        approve(&mut host).await;
        let event = tokio::time::timeout(Duration::from_secs(5), host.bg_rx.recv())
            .await
            .unwrap()
            .unwrap();
        if attempt < 2 {
            f.paths
                .auth_store()
                .save_api_key("anthropic", "freshly_saved_value")
                .unwrap();
        } else {
            host.runtime
                .repository
                .update_session_title(host.session_id, "modified externally")
                .unwrap();
        }
        host.handle_background(event).await;
        let screen = draw(&mut host);
        assert!(screen.contains("unavailable"));
        for value in [
            "tui-test-key",
            "freshly_saved_value",
            "stale private response",
        ] {
            assert!(!screen.contains(value));
        }
        assert_eq!(sent(&host), 0);
    }
    provider.shutdown();
}
